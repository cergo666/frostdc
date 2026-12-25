# Совместимость с ADC 1.0 и ADC-EXT

Сверка с [ADC Protocol 1.0](https://dc-protocols.github.io/ADC.html) и [ADC Extensions](https://dc-protocols.github.io/ADC-EXT.html). Статус относится к клиентской роли FrostDC.

| Раздел спецификации | Реализация и границы |
| --- | --- |
| Базовый транспорт и сессия (`BASE`, `BAS0`, `TIGR`) | Рукопожатие `HSUP` / `ISUP`, назначение `ISID`, публикация и дельта-обновление `BINF` (включая `ID`, `PD`, `NI`, `DE`, `EM`, `AP`, `VE`, `SS`, `SF`, `SL`, `HN`/`HR`/`HO`, `I4`/`I6`, `U4`/`U6`, `SU`, `KP`), смена ника `BINF NI`, корректный выход `IQUI`. |
| Аутентификация и статусы (`IGPA` / `HPAS`, `ISTA`) | Проверка пароля `HPAS` по `Tiger(password || Base32_decode(GPA))`, обработка кодов `ISTA` (`0xx`/`1xx`/`2xx`), перенаправление `RD` с изоляцией пароля исходного хаба, обработка `IQUI` (`MS`/`RD`/`TL`/`ID`). |
| Чат (`IMSG`, `BMSG`, `DMSG`, `EMSG`) | Общий и личный чат, системные сообщения хаба `IMSG`, эхо-сообщения `EMSG`, действие `/me` (`ME1`), метки времени `TS` и маршрутизация `PM`. |
| Поиск (`SCH`, `RES`, `SUDP`, `SEGA`, `ASCH`) | Активный `BSCH` с шифрованием `URES` через `SUDP` (AES-128-CBC + PKCS#7) и пассивный `FSCH` (`+TCP4`/`+TCP6`). Обработка входящих запросов `SCH` с фильтрами `TR`, `AN`, `NO`, `EX`, `EQ`, `GE`, `LE`, `TY`, `GR` (`SEGA`) и `RX` (`ASCH`, с ограничением длины и памяти). |
| Передачи C-C (`CGET`, `CSND`, `CGFI`, `CSTA`, `BZIP`, `ZST1`) | Активные (`DCTM`) и пассивные (`DRCM` → `DCTM`) передачи для файллистов и файлов из очереди, обработка входящих `DRCM` на отдаче, метаданные `CGFI`, коды ошибок `CSTA` (`251` — не найдено, `253` — нет слотов, позиция `QP`), частичные файллисты `CGET list`, сжатие `ZL1`/`ZS1`, проверка дерева Меркла `tthl` и возобновление скачивания. |
| Расширения хаба и сети (`ZLIF`, `BLOM`, `FAIL`, `HBRI`, `KEYP`, `UCMD`, `DHT0`) | Сжатие потока хаба `IZON`/`IZOF` (`ZLIF`) с ограничением буфера, построение и отдача фильтра Блума `IGET blom` → `HSND blom` (`BLOM`), резервные адреса `FO` (`FAIL`), проверка обратного подключения `IHBR` → `HHBR` (`HBRI`), проверка сертификата TLS по `KP` (`KEYP`), пользовательские команды `ICMD` (`UCMD`) и сбор узлов `DHT0`. |
| Ограничения | Полноценный проход двойного NAT через `NAT0` (`DRNT`/`DNAT`) и прямой чат `CCPM` на ADC-хабах пока остаются частичными (CCPM полностью реализован для NMDC). |

## Проверки

- `cargo test --locked -p dc-proto` — модульные тесты кодека ADC, `KEYP`, `GPA`/`PAS`, `SEGA`, `SUDP` и `BLOM`.
- `cargo test --locked -p dc-core --test adc_protocol` — локальные интеграционные тесты ADC 1.0 и ADC-EXT (авторизация `IGPA`/`HPAS`, `ZLIF`, редиректы, `BLOM`, `SEGA`/`SUDP`/`FSCH`, `DCTM`/`DRCM`, `CGFI`/`CSTA`, очередь загрузок с проверкой TTH).
- `cargo test --locked -p dc-core --test loopback_p2p --test peer_browser` — дополнительные проверки ADC/ADCS и совместимости.
