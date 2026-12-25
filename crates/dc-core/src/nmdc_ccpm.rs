use crate::{
    engine::{ChatMessage, EngineEvent},
    tls::TlsMaterial,
    CoreError,
};
use dc_proto::{escape_nmdc, lock_to_key, unescape_nmdc, NmdcCommand, NmdcEncoding};
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    sync::{broadcast, mpsc, oneshot},
};

const LOCK: &[u8] = b"EXTENDEDPROTOCOLABCABCABCABCABCABC";
const MAX_FRAME: usize = 64 * 1024;

#[derive(Debug)]
pub(crate) enum Transport {
    Listen(oneshot::Receiver<TcpStream>),
    Connect(SocketAddr),
    Nat {
        local: SocketAddr,
        remote: SocketAddr,
        server: bool,
    },
}

pub(crate) enum Update {
    Ready(String, u64),
    Ended(String, u64),
}

pub(crate) const MAX_ATTACHMENT: u64 = 10 * 1024 * 1024;
const PART: usize = 64 * 1024;
const MAX_OFFERS: usize = 32;

pub(crate) enum Command {
    Message(String),
    Download(String, oneshot::Sender<Result<Vec<u8>, CoreError>>),
    VerifyWallet(
        crate::FdcxWallet,
        oneshot::Sender<Result<Vec<u8>, CoreError>>,
    ),
    Release,
}

struct Attachment {
    hash: String,
    name: String,
    size: u64,
}

impl Attachment {
    fn parse(value: &str) -> Option<Self> {
        let mut fields = value.splitn(3, ' ');
        let hash = fields
            .next()?
            .parse::<dc_proto::TthValue>()
            .ok()?
            .to_base32();
        let size = fields.next()?.parse().ok()?;
        let name = unescape_nmdc(fields.next()?);
        (size > 0 && size <= MAX_ATTACHMENT && !name.is_empty() && name.len() <= 255)
            .then_some(Self { hash, name, size })
    }

    fn from_magnet(value: &str) -> Option<Self> {
        let link = dc_proto::MagnetLink::parse(value).ok()?;
        let name = link.name?;
        let size = link.size?;
        (name.len() <= 255 && !name.is_empty() && (1..=MAX_ATTACHMENT).contains(&size)).then(|| {
            Self {
                hash: link.tth.to_base32(),
                name,
                size,
            }
        })
    }

    fn uri(&self) -> String {
        dc_proto::MagnetLink::new(
            self.hash.parse().expect("validated attachment TTH"),
            Some(self.size),
            Some(self.name.clone()),
        )
        .to_uri()
    }
}

enum Frame {
    Line(bytes::Bytes),
    Piece {
        hash: String,
        offset: usize,
        payload: bytes::Bytes,
    },
}

#[derive(Default)]
struct ChannelCodec {
    piece: Option<(String, usize, usize)>,
}

impl tokio_util::codec::Decoder for ChannelCodec {
    type Item = Frame;
    type Error = std::io::Error;

    fn decode(&mut self, data: &mut bytes::BytesMut) -> Result<Option<Frame>, Self::Error> {
        let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidData, "Invalid CCPM frame");
        loop {
            if let Some((_, _, size)) = &self.piece {
                if data.len() < *size {
                    return Ok(None);
                }
                let (hash, offset, size) = self.piece.take().expect("piece header present");
                return Ok(Some(Frame::Piece {
                    hash,
                    offset,
                    payload: data.split_to(size).freeze(),
                }));
            }
            let Some(end) = data
                .iter()
                .take(MAX_FRAME + 1)
                .position(|byte| *byte == b'|')
            else {
                if data.len() > MAX_FRAME {
                    return Err(invalid());
                }
                return Ok(None);
            };
            let mut line = data.split_to(end + 1);
            line.truncate(end);
            if let Some(piece) = line.strip_prefix(b"$FILEDATA ") {
                let header = std::str::from_utf8(piece).map_err(|_| invalid())?;
                let mut fields = header.split_ascii_whitespace();
                let hash = fields
                    .next()
                    .filter(|hash| hash.parse::<dc_proto::TthValue>().is_ok())
                    .ok_or_else(invalid)?;
                let offset = fields
                    .next()
                    .and_then(|offset| offset.parse::<usize>().ok())
                    .ok_or_else(invalid)?;
                let size = fields
                    .next()
                    .and_then(|size| size.parse::<usize>().ok())
                    .filter(|size| (1..=PART).contains(size))
                    .ok_or_else(invalid)?;
                if fields.next().is_some() {
                    return Err(invalid());
                }
                self.piece = Some((hash.to_owned(), offset, size));
            } else {
                // Consume an empty frame too: it is the channel keep-alive.
                return Ok(Some(Frame::Line(line.freeze())));
            }
        }
    }
}

struct Incoming {
    offer: Attachment,
    data: Vec<u8>,
    deadline: Instant,
    reply: oneshot::Sender<Result<Vec<u8>, CoreError>>,
}

struct Outgoing {
    hash: String,
    file: tokio::fs::File,
    offset: u64,
    size: u64,
}

pub(crate) struct Channel {
    pub id: u64,
    pub connecting: bool,
    pub nat: bool,
    pub ready: bool,
    pub sender: mpsc::Sender<Command>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(crate) struct Waiting {
    pub until: Instant,
    pub offered: bool,
    pub messages: Vec<String>,
}

impl Waiting {
    pub fn new(offered: bool) -> Self {
        Self {
            until: Instant::now() + Duration::from_secs(12),
            offered,
            messages: Vec::new(),
        }
    }
}

pub(crate) struct Context {
    pub tls: TlsMaterial,
    pub nick: String,
    pub peer: String,
    pub hub: String,
    pub encoding: NmdcEncoding,
    pub events: broadcast::Sender<EngineEvent>,
    pub transfers: crate::transfer::TransferManager,
}

trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

pub(crate) fn spawn(
    context: Context,
    transport: Transport,
    id: u64,
    updates: mpsc::Sender<Update>,
) -> Channel {
    let connecting = matches!(
        transport,
        Transport::Connect(_) | Transport::Nat { server: false, .. }
    );
    let nat = matches!(transport, Transport::Nat { .. });
    let (sender, receiver) = mpsc::channel(32);
    let task = tokio::spawn(async move {
        let peer = context.peer.clone();
        let _ = run(context, transport, connecting, id, &updates, receiver).await;
        let _ = updates.send(Update::Ended(peer, id)).await;
    });
    Channel {
        id,
        connecting,
        nat,
        ready: false,
        sender,
        task,
    }
}

async fn run(
    context: Context,
    transport: Transport,
    connecting: bool,
    id: u64,
    updates: &mpsc::Sender<Update>,
    mut messages: mpsc::Receiver<Command>,
) -> Result<(), CoreError> {
    let wallet = context.transfers.fdcx_peer_address(&context.hub);
    let (stream, peer_wallet, pin) = tokio::time::timeout(Duration::from_secs(12), async {
        let nat_v6 = matches!(transport, Transport::Nat { remote, .. } if remote.is_ipv6());
        let nat = matches!(transport, Transport::Nat { .. });
        let tcp = match transport {
            Transport::Connect(address) => TcpStream::connect(address).await?,
            Transport::Listen(receiver) => {
                receiver.await.map_err(|_| error("Приём CCPM отменён"))?
            }
            Transport::Nat { local, remote, .. } => crate::nmdc_nat::dial(local, remote).await?,
        };
        if nat {
            socket2::SockRef::from(&tcp).set_linger(Some(Duration::ZERO))?;
        }
        let (mut stream, pin): (Box<dyn Stream>, Option<String>) = if connecting {
            let connector = if nat_v6 {
                context.tls.nat_ip6_connector()?
            } else {
                context.tls.nmdc_peer_connector()?
            };
            let name =
                rustls::pki_types::ServerName::try_from("localhost").expect("valid server name");
            let socket = connector.connect(name, tcp).await?;
            let pin = socket
                .get_ref()
                .1
                .peer_certificates()
                .and_then(|certs| certs.first())
                .map(|cert| dc_proto::compute_keyprint(cert.as_ref()));
            (Box::new(socket), pin)
        } else {
            let socket = context
                .transfers
                .nmdc_acceptor(&context.hub, nat_v6)?
                .accept(tcp)
                .await?;
            let pin = socket
                .get_ref()
                .1
                .peer_certificates()
                .and_then(|certs| certs.first())
                .map(|cert| dc_proto::compute_keyprint(cert.as_ref()));
            (Box::new(socket), pin)
        };
        let peer_wallet = handshake(&mut stream, &context, connecting, wallet.is_some()).await?;
        Ok::<_, CoreError>((stream, peer_wallet && wallet.is_some(), pin))
    })
    .await
    .map_err(|_| error("Истекло время открытия CCPM"))??;
    updates
        .send(Update::Ready(context.peer.clone(), id))
        .await
        .map_err(|_| error("Хаб отключён"))?;
    let (stream_in, mut stream_out) = tokio::io::split(stream);
    // Keep the frame reader outside select so simultaneous output never
    // cancels a partial command or binary piece.
    let mut frames = tokio_util::codec::FramedRead::new(stream_in, ChannelCodec::default());
    use futures::StreamExt;
    use tokio::io::AsyncReadExt;
    let mut announced_wallet = wallet.filter(|_| peer_wallet);
    let mut advertised_by_peer: Option<String> = None;
    if let Some(address) = &announced_wallet {
        stream_out
            .write_all(format!("$FDCX {address}|").as_bytes())
            .await?;
    }
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut last_write = Instant::now();
    let mut received = std::collections::BTreeMap::<String, Attachment>::new();
    let mut offered = std::collections::BTreeMap::<String, Attachment>::new();
    let mut incoming = None::<Incoming>;
    let mut outgoing = None::<Outgoing>;
    loop {
        tokio::select! {
            _ = tick.tick() => {
                if incoming.as_ref().is_some_and(|file| file.deadline <= Instant::now() || file.reply.is_closed()) {
                    if let Some(file) = incoming.take() {
                        let _ = file.reply.send(Err(error("Время загрузки вложения CCPM истекло")));
                    }
                    // Without a cancellation frame an old response can still
                    // arrive. Close the channel before starting another request.
                    return Ok(());
                }
                if peer_wallet {
                    let current = context.transfers.fdcx_peer_address(&context.hub);
                    if current != announced_wallet {
                        let line = current.as_deref().map_or_else(|| "$FDCX|".into(), |address| format!("$FDCX {address}|"));
                        stream_out.write_all(line.as_bytes()).await?;
                        announced_wallet = current;
                        last_write = Instant::now();
                    }
                }
                if last_write.elapsed() >= Duration::from_secs(120) {
                    stream_out.write_all(b"|").await?;
                    last_write = Instant::now();
                }
            }
            command = messages.recv() => {
                match command {
                    Some(Command::Message(message)) => {
                        let attachment = Attachment::from_magnet(&message).filter(|offer| {
                            offered.len() < MAX_OFFERS && context.transfers.chat_attachment(&offer.hash, &context.hub).is_some()
                        });
                        if let Some(offer) = attachment {
                            let name = escape_nmdc(&offer.name);
                            stream_out.write_all(format!("$FILE {} {} {name}|", offer.hash, offer.size).as_bytes()).await?;
                            offered.insert(offer.hash.clone(), offer);
                        } else {
                            let body = escape_nmdc(&message);
                            stream_out.write_all(format!("$MSG {body}|").as_bytes()).await?;
                        }
                        chat(&context, message, true);
                    }
                    Some(Command::Download(hash, reply)) => {
                        if incoming.is_some() {
                            let _ = reply.send(Err(error("Канал CCPM уже загружает вложение")));
                        } else if let Some(offer) = received.remove(&hash) {
                            stream_out.write_all(format!("$FILEGET {hash}|").as_bytes()).await?;
                            incoming = Some(Incoming {
                                data: Vec::with_capacity(offer.size as usize), offer,
                                deadline: Instant::now() + Duration::from_secs(20), reply,
                            });
                        } else {
                            let _ = reply.send(Err(error("Вложения с таким TTH нет в канале CCPM")));
                        }
                    }
                    Some(Command::VerifyWallet(expected, reply)) => {
                        let confirmed = advertised_by_peer.as_deref() == Some(expected.address.as_str())
                            && pin.as_deref() == Some(expected.keyprint.as_str());
                        let _ = reply.send(if confirmed { Ok(Vec::new()) } else {
                            Err(error("Адрес FDCX в прямом чате не подтверждён"))
                        });
                    }
                    Some(Command::Release) => {
                        stream_out.write_all(b"$Close transfer|").await?;
                        let _ = tokio::time::timeout(Duration::from_secs(2), frames.next()).await;
                        return Ok(());
                    }
                    None => return Ok(()),
                }
                last_write = Instant::now();
            }
            frame = frames.next() => {
                let Some(Ok(frame)) = frame else { return Ok(()) };
                match frame {
                    Frame::Line(line) => {
                        let Ok(line) = std::str::from_utf8(&line) else { return Err(error("Некорректный UTF-8 в CCPM")); };
                        if let Some(message) = line.strip_prefix("$MSG ") {
                            chat(&context, unescape_nmdc(message), false);
                        } else if let Some(offer) = line.strip_prefix("$FILE ").and_then(Attachment::parse) {
                            if received.len() >= MAX_OFFERS { received.pop_first(); }
                            chat(&context, offer.uri(), false);
                            received.insert(offer.hash.clone(), offer);
                        } else if let Some(hash) = line.strip_prefix("$FILEGET ").filter(|hash| hash.parse::<dc_proto::TthValue>().is_ok()) {
                            let mut reason = "gone";
                            if outgoing.is_some() {
                                reason = "busy";
                            } else if let Some(offer) = offered.get(hash) {
                                if let Some((path, size)) = context.transfers.chat_attachment(hash, &context.hub) {
                                    if size == offer.size {
                                        if let Ok(file) = tokio::fs::File::open(path).await {
                                            outgoing = Some(Outgoing { hash: hash.to_owned(), file, offset: 0, size });
                                            continue;
                                        }
                                    } else if size > MAX_ATTACHMENT { reason = "toobig"; }
                                }
                            }
                            stream_out.write_all(format!("$FILENO {hash} {reason}|").as_bytes()).await?;
                        } else if let Some((hash, _)) = line.strip_prefix("$FILENO ").and_then(|line| line.split_once(' ')) {
                            if incoming.as_ref().is_some_and(|file| file.offer.hash == hash) {
                                let file = incoming.take().expect("requested file");
                                let _ = file.reply.send(Err(error("Участник не передал вложение через CCPM")));
                            }
                        } else if peer_wallet && (line == "$FDCX" || line.starts_with("$FDCX ")) {
                            advertised_by_peer = line.strip_prefix("$FDCX ").filter(|address| {
                                crate::nmdc_fdcx::address_network(address).is_some_and(|network| {
                                    announced_wallet.as_ref().and_then(|own| crate::nmdc_fdcx::address_network(own)) == Some(network)
                                })
                            }).map(str::to_owned);
                        } else if line == "$Close transfer" {
                            return Ok(());
                        } else if line.starts_with("$FILE ") {
                            // Invalid or excessive offers are ignored.
                        } else if !line.is_empty() {
                            stream_out.write_all(b"$Error Unsupported CCPM command|").await?;
                            return Err(error("Неподдерживаемая команда CCPM"));
                        }
                    }
                    Frame::Piece { hash, offset, payload } => {
                        let Some(file) = incoming.as_mut() else { return Err(error("Незапрошенное вложение CCPM")); };
                        if file.offer.hash != hash || offset != file.data.len()
                            || offset + payload.len() > file.offer.size as usize {
                            return Err(error("Некорректный фрагмент вложения CCPM"));
                        }
                        file.data.extend_from_slice(&payload);
                        file.deadline = Instant::now() + Duration::from_secs(20);
                        if file.data.len() == file.offer.size as usize {
                            let file = incoming.take().expect("requested file");
                            let correct = dc_proto::merkle::compute_subtree_root(&file.data).to_base32() == file.offer.hash;
                            let _ = file.reply.send(if correct { Ok(file.data) } else { Err(error("Контрольная сумма вложения CCPM не совпала")) });
                        }
                    }
                }
            }
            _ = std::future::ready(()), if outgoing.is_some() => {
                let file = outgoing.as_mut().expect("active attachment");
                let size = (file.size - file.offset).min(PART as u64) as usize;
                let mut payload = vec![0; size];
                if file.file.read_exact(&mut payload).await.is_err() {
                    let hash = &file.hash;
                    stream_out.write_all(format!("$FILENO {hash} gone|").as_bytes()).await?;
                    outgoing = None;
                    continue;
                }
                let header = format!("$FILEDATA {} {} {size}|", file.hash, file.offset);
                tokio::time::timeout(Duration::from_secs(15), async {
                    stream_out.write_all(header.as_bytes()).await?;
                    stream_out.write_all(&payload).await
                }).await.map_err(|_| error("Передача вложения CCPM остановилась"))??;
                file.offset += size as u64;
                last_write = Instant::now();
                if file.offset == file.size { outgoing = None; }
            }
        }
    }
}

async fn handshake<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    context: &Context,
    connecting: bool,
    wallet: bool,
) -> Result<bool, CoreError> {
    if connecting {
        greeting(stream, context).await?;
    }
    let greeting_frame = crate::transfer::read_frame(stream, b'|', MAX_FRAME).await?;
    if !matches!(NmdcCommand::parse_bytes(&greeting_frame, &context.encoding), NmdcCommand::MyNick(nick) if nick == context.peer)
    {
        return Err(error("Подключился другой участник CCPM"));
    }
    let frame = crate::transfer::read_frame(stream, b'|', MAX_FRAME).await?;
    let NmdcCommand::Lock { lock, .. } = NmdcCommand::parse_bytes(&frame, &context.encoding) else {
        return Err(error("Ожидался Lock для CCPM"));
    };
    if !connecting {
        greeting(stream, context).await?;
        answer(stream, &lock, false, wallet).await?;
    }
    let (mut role, mut ccpm, mut peer_wallet) = (false, false, false);
    for _ in 0..12 {
        let frame = crate::transfer::read_frame(stream, b'|', MAX_FRAME).await?;
        if frame.starts_with(if connecting {
            b"$Direction Upload "
        } else {
            b"$Direction PM "
        }) {
            role = true;
        }
        if frame.starts_with(b"$Supports ") {
            peer_wallet |= frame
                .split(|&byte| byte == b' ')
                .any(|feature| feature == b"FDCX");
            ccpm |= frame
                .split(|&byte| byte == b' ')
                .any(|feature| feature == b"CCPM");
        }
        if let Some(key) = frame.strip_prefix(b"$Key ") {
            if key != lock_to_key(LOCK) || !role || (!connecting && !ccpm) {
                return Err(error("Неверное рукопожатие CCPM"));
            }
            if connecting {
                answer(stream, &lock, true, wallet).await?;
                if !crate::transfer::read_frame(stream, b'|', MAX_FRAME)
                    .await?
                    .is_empty()
                {
                    return Err(error("Участник не подтвердил CCPM"));
                }
            } else {
                stream.write_all(b"|").await?;
            }
            return Ok(peer_wallet);
        }
    }
    Err(error("Участник не согласовал CCPM"))
}

async fn greeting<S: AsyncWrite + Unpin>(
    stream: &mut S,
    context: &Context,
) -> Result<(), CoreError> {
    let lock = std::str::from_utf8(LOCK).expect("ASCII lock");
    stream
        .write_all(&context.encoding.encode(&format!(
            "$MyNick {}|$Lock {lock} Pk=FrostDC|",
            context.nick
        )))
        .await?;
    Ok(())
}

async fn answer<S: AsyncWrite + Unpin>(
    stream: &mut S,
    lock: &[u8],
    connecting: bool,
    wallet: bool,
) -> Result<(), CoreError> {
    let feature = if wallet { " FDCX" } else { "" };
    let mut answer = if connecting {
        format!("$Supports CCPM{feature}|$Direction PM 5678|$Key ").into_bytes()
    } else {
        format!("$Supports ADCGet{feature}|$Direction Upload 1234|$Key ").into_bytes()
    };
    answer.extend_from_slice(&lock_to_key(lock));
    answer.push(b'|');
    stream.write_all(&answer).await?;
    Ok(())
}

fn chat(context: &Context, message: String, outgoing: bool) {
    let (from, to) = if outgoing {
        (&context.nick, &context.peer)
    } else {
        (&context.peer, &context.nick)
    };
    let _ = context.events.send(EngineEvent::Chat(ChatMessage {
        hub_url: context.hub.clone(),
        from: from.clone(),
        to: Some(to.clone()),
        text: message,
        timestamp: chrono::Utc::now().timestamp(),
        is_pm: true,
        outgoing,
    }));
}

fn error(message: &str) -> CoreError {
    CoreError::Transfer(message.into())
}
