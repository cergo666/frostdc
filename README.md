# FrostDC

Компактный, быстрый и мультиплатформенный клиент сетей **Direct Connect (NMDC / ADC / ADCS / DHT)**, написанный с нуля на чистом **Rust** без внешних C++-зависимостей (Qt, GTK, OpenSSL, PCRE2, Lua, Aspell, CMake).

## Возможности

- **Протоколы:**
  - **NMDC** (`dchub://`, `nmdcs://`) со строгим соблюдением кодировки хаба (`encoding_rs`: UTF-8, Windows-1251, Windows-1252 и др. — защита от подделки ника через UTF-8).
  - **ADC / ADCS** (`adc://`, `adcs://`) с **TLS 1.2/1.3** на чистом Rust (`rustls` + `ring` + `rcgen`) и проверкой сертификатов `KEYP` (`SHA256/<base32>`).
  - **StrongDC++ Kademlia DHT** (UDP-кодек с `zlib` + RC4 + UDP key, таблица маршрутизации `KBucket`, сохранение узлов в SQLite и сбор `DHT0`-пиров с подключённых ADC-хабов).
  - Современные расширения протокола: `ZST1` (Zstandard для файллистов `.xml.zst` и трансферов), `MCN1`, `SUDP` (шифрованные AES-128-CBC UDP-ответы поиска), `BLOM`, `CCPM`/`DMSG`, `HBRI`, `PFSR`, **Hub Failover** и `OverlapChunks`.
- **Хранилище и шара:**
  - Единая база **SQLite (`HashStore.sqlite3`)** в режиме WAL вместо старых `HashIndex.xml` + `HashData.dat`.
  - Многопоточный хэшер **Tiger Tree (TTH)** на `rayon` — неизменившиеся файлы пропускаются мгновенно.
  - Временные шары файлов drag-and-drop в чат с автогенерацией magnet-ссылки.
  - **Неразрушающий мигратор** настроек, избранных хабов, шар и очереди из старых `DCPlusPlus.xml`, `Favorites.xml`, `Queue.xml`.
- **Безопасность:**
  - Ограничители скорости/флуда (`RateLimiter`), проверка приватных IP (`is_private_or_local_ip`), CIDR-фильтр `IpFilter`, лимиты буферизации команд хаба.
- **Актуальные сетевые ресурсы из коробки:**
  - **Публичные хаблисты (параллельная загрузка с дедупликацией):**
    - `https://dchublist.org/hublist.xml.bz2`
    - `https://dchublist.org/adchublist.xml.bz2`
    - `https://dcnf.github.io/Hublist/hublist.xml.bz2`
    - `https://www.te-home.net/?do=hublist&get=hublist.xml.bz2`
    - `https://hublist.pwiam.com/hublist.xml.bz2`
    - `https://hublist.eu/hublist.xml.bz2`
    - `https://dchublist.ru/hublist.xml.bz2`
    - `https://dchublist.biz/?do=hublist&get=hublist.xml.bz2`
  - **DHT Bootstrap:** `https://dht.hublist.eu/dcDHT.php` (с совместимым `User-Agent: StrongDC++ v2.43`) + локальный кэш в SQLite + сбор `DHT0`-пиров из ADC-хабов.
  - **GeoIP (IPv4 + IPv6 `.mmdb` с автообновлением):**
    - `https://github.com/iceman50/exp-geoip2/releases/latest/download/GeoLite2-Country.mmdb`
    - `https://cdn.jsdelivr.net/npm/geolite2-country/GeoLite2-Country.mmdb.gz`
  - **Определение внешнего IP:** `https://api.ipify.org`, `https://ipv4.icanhazip.com`, `https://api64.ipify.org`, `https://ipv6.icanhazip.com` + UPnP IGD (`igd-next`).
- **Два компактных бинарника:**
  - `frostdc` — кроссплатформенный десктопный клиент на **Slint** (тёмная/светлая темы, вкладки хабов и файллистов с ADL-фильтром, drag-and-drop временные шары, кликабельные `magnet:`, виртуализированные таблицы на десятки тысяч пользователей/хабов/результатов).
  - `frostdcd` — headless-демон с JSON-RPC 2.0 (`/jsonrpc`) и WebSocket (`/ws`), встроенным CLI-клиентом управления (`frostdcd ctl`), калькулятором TTH (`frostdcd tth`) и мигратором (`frostdcd migrate`).

## Архитектура репозитория

```text
frostdc/
├── crates/
│   ├── dc-proto/      # Без-IO парсеры и криптография: Tiger-192, TTH, Base32, CID/PID, NMDC, ADC, SUDP, DHT, Bloom, Magnet
│   ├── dc-storage/    # SQLite WAL HashStore, rayon-хэшер, .xml/.bz2/.zst файллисты, TOML-конфиг, мигратор XML
│   ├── dc-core/       # Асинхронный движок на Tokio: хабы, P2P-трансферы (TLS/ZST1/TTHL), DHT, GeoIP, хаблисты, UPnP/SOCKS5
│   └── dc-rpc/        # JSON-RPC 2.0 + WebSocket сервер на axum
└── bins/
    ├── frostdc/       # Нативный GUI клиент на Slint
    └── frostdcd/      # Headless-демон, CLI-контроллер, TTH-утилита и мигратор
```

## Сборка и запуск

Для графического клиента нужен Rust 1.95 или новее. Интерфейс использует Slint с программным рендерингом и [иконки Lucide](bins/frostdc/ui/icons/LICENSE).

### Зависимости на Linux (Debian/Ubuntu)

```bash
sudo apt-get install -y \
  libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
  libxkbcommon-dev libwayland-dev libgl1-mesa-dev
```

На Windows и macOS дополнительные системные библиотеки не требуются (SQLite и TLS собираются встроенно).

### Команды Cargo

```bash
# Проверка форматирования, линты и тесты
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Сборка релизных бинарников
cargo build --workspace --release
```

### Использование

```bash
# Запустить графический клиент (или сразу передать ссылку)
./target/release/frostdc
./target/release/frostdc adcs://hub.example.org:16591

# Запустить headless-демон с JSON-RPC 2.0 + WebSocket
./target/release/frostdcd daemon --listen 127.0.0.1:3121

# Управление демоном из CLI
./target/release/frostdcd ctl status
./target/release/frostdcd ctl hubs
./target/release/frostdcd ctl connect adcs://hub.example.org:16591
./target/release/frostdcd ctl hublists
./target/release/frostdcd ctl geoip-update
./target/release/frostdcd ctl stop

# Посчитать TTH и вывести magnet-ссылку
./target/release/frostdcd tth /path/to/file.bin

# Перенести настройки из старого EiskaltDC++ / DC++
./target/release/frostdcd migrate ~/.config/eiskaltdc++
```

## Лицензия

Проект распространяется под лицензией **GNU General Public License v3.0 or later** — см. файл [LICENSE](LICENSE).

---

## Благодарности и источники вдохновения

FrostDC не появился бы без работы разработчиков экосистемы Direct Connect:

- **[DC++](https://dcplusplus.sourceforge.io/)** (*Jacek Sieka / arnetheduck* и контрибьюторы) — эталонная реализация протоколов Direct Connect и ADC.
- **[EiskaltDC++](https://github.com/eiskaltdcpp/eiskaltdcpp)** (*Boris Pek / tehnick*, *Eugene Petrov* и все участники, включая мейнтейнеров ветки 2.6.x) — кроссплатформенный клиент и JSON-RPC демон, с изучения которого началась работа над FrostDC.
- **[DC++ Experimental](https://github.com/iceman50/DCPlusPlus-Experimental)** (*iceman50*, а также [exp-geoip2](https://github.com/iceman50/exp-geoip2)) — вдохновение для перехода на SQLite `HashStore`, сжатия Zstandard (`ZST1`/`.xml.zst`), `MCN1`, `CCPM`/`DMSG`, `HBRI`, Hub Failover, строгого декодирования NMDC, лимитов безопасности, тёмной темы и интеграции GeoLite2 `.mmdb`.
- **[FlylinkDC++](https://github.com/pavel-pimenov/flylinkdc-r6xx)** (*Pavel Pimenov*, включая [dht-server-php](https://github.com/pavel-pimenov/dht-server-php)) — вдохновение для сегментного скачивания, автообновляемых сетевых ресурсов/GeoIP и серверной экосистемы DC DHT.
- **[StrongDC++](http://strongdc.sourceforge.net/)** (*Big Muscle*) — спецификация Kademlia DHT поверх UDP для DC, сегментной загрузки и Partial File Sharing (PFSR).
- **[AirDC++](https://www.airdcpp.net/)** — развитие современных расширений ADC (`HBRI`, `MCN1`, `SUDP`, профили шары и расширенные метаданные файллистов).
- **Eli Biham & Ross Anderson** — алгоритм хэширования **Tiger-192**.

[Совместимость с NMDC 1.6 и настройки клиента](docs/nmdc-compatibility.md)
