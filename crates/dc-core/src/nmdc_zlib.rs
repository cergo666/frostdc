use flate2::{Decompress, FlushDecompress, Status};

pub(crate) struct Pipe {
    decoder: Decompress,
    input: Vec<u8>,
}

impl Pipe {
    pub(crate) fn new() -> Self {
        Self {
            decoder: Decompress::new(true),
            input: Vec::new(),
        }
    }

    /// The caller retains the pipe until the zlib stream ends. Bytes after its trailer are plaintext.
    pub(crate) fn decode(
        &mut self,
        data: &[u8],
        output: &mut Vec<u8>,
        limit: usize,
    ) -> Option<bool> {
        if self.input.len().checked_add(data.len())? > limit {
            return None;
        }
        self.input.extend_from_slice(data);
        let mut offset = 0;
        let mut buffer = [0; 8192];
        loop {
            let (before_in, before_out) = (self.decoder.total_in(), self.decoder.total_out());
            let status = self
                .decoder
                .decompress(&self.input[offset..], &mut buffer, FlushDecompress::None)
                .ok()?;
            let consumed = (self.decoder.total_in() - before_in) as usize;
            let written = (self.decoder.total_out() - before_out) as usize;
            offset += consumed;
            if output.len().checked_add(written)? > limit {
                return None;
            }
            output.extend_from_slice(&buffer[..written]);
            if status == Status::StreamEnd {
                if output.len().checked_add(self.input.len() - offset)? > limit {
                    return None;
                }
                output.extend_from_slice(&self.input[offset..]);
                return Some(true);
            }
            if consumed == 0 && written == 0 {
                self.input.drain(..offset);
                return Some(false);
            }
        }
    }
}

pub(crate) fn line(data: &[u8], limit: usize) -> Option<Vec<u8>> {
    let mut unescaped = Vec::with_capacity(data.len());
    let mut bytes = data.iter().copied();
    while let Some(byte) = bytes.next() {
        unescaped.push(match byte {
            b'\\' => match bytes.next()? {
                b'\\' => b'\\',
                b'P' => b'|',
                _ => return None,
            },
            _ => byte,
        });
    }
    let mut decoder = flate2::read::ZlibDecoder::new(unescaped.as_slice());
    let mut output = Vec::new();
    use std::io::Read;
    (&mut decoder)
        .take(limit as u64 + 1)
        .read_to_end(&mut output)
        .ok()?;
    (output.len() <= limit && decoder.total_in() as usize == unescaped.len()).then_some(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    fn compress(data: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn pipe_handles_fragmented_zlib_and_following_plaintext() {
        let payload = b"$Hello Frost|$HubName Test|";
        let mut data = compress(payload);
        let last = data.len() - 3;
        data.extend_from_slice(b"$Quit Peer|");
        let mut output = Vec::new();
        let mut pipe = Pipe::new();
        for byte in &data[..last] {
            assert_eq!(pipe.decode(&[*byte], &mut output, 1024), Some(false));
        }
        assert_eq!(pipe.decode(&data[last..], &mut output, 1024), Some(true));
        assert_eq!(output, b"$Hello Frost|$HubName Test|$Quit Peer|");
        assert!(Pipe::new().decode(&data, &mut Vec::new(), 9).is_none());
    }

    #[test]
    fn zline_unescapes_and_limits_the_output() {
        let payload = b"$Quit Peer|".repeat(20);
        let mut wire = Vec::new();
        for byte in compress(&payload) {
            match byte {
                b'\\' => wire.extend_from_slice(b"\\\\"),
                b'|' => wire.extend_from_slice(b"\\P"),
                byte => wire.push(byte),
            }
        }
        assert_eq!(line(&wire, 512), Some(payload));
        assert!(line(&wire, 5).is_none());
    }
}
