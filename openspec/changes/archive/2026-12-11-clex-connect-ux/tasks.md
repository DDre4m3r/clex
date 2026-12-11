# Tasks

## 1. Автогенерация бандла `Clex.app` на macOS для CLI-установки

- [x] 1.1 Реализовать в `clex::daemon` автоматическую сборку и обновление временного бандла `<config_dir>/Clex.app` на macOS (`Contents/Info.plist` с `LSUIElement = true` и `CFBundleIconFile = "icon.icns"`, `Contents/Resources/icon.icns` из встроенного `clex/macos/icon.icns`, `Contents/MacOS/clex` и ad-hoc `codesign`) перед запуском фонового демона; написать unit-тест генерации структуры `Clex.app` и проверить через `cargo test -p clex`

## 2. Хранение читаемых имен пиров и односторонний ввод кода подключения

- [x] 2.1 Расширить модель хранения пиров в `clex::pairing` до `PeerRecord { name: String, mode: PeerMode, connected: bool }` (с обратной совместимостью для старых JSON-записей), добавить поиск и переключение состояния `connected` по человекочитаемому имени пира и покрыть unit-тестами (`cargo test -p clex pairing`)
- [x] 2.2 Обновить протокол привязки и mDNS-обнаружения (`clex::pairing` и `clex::pairing::discovery`): добавить передачу системного `hostname` в mDNS и рукопожатие, реализовать автоматический выбор роли (первое устройство генерирует и показывает 6-значный код, второе обнаруживает ожидающие хосты по mDNS — со списком выбора при нескольких хостах — и просит ввести код) и запрос читаемого имени устройства с автовариантом (`hostname`); проверить unit-тестами рукопожатия (`cargo test -p clex pairing`)

## 3. Команды `start` / `connect` / `disconnect` и постоянное P2P-соединение

- [x] 3.1 Обновить `clex::daemon` и `clex::daemon::p2p`: передавать в активную синхронизацию пиров с `connected = true`, поддерживать активное P2P-присутствие (presence/сессию) с онлайн-пирами сразу после `start`/`connect`/`Reload` и закрывать соединение при `disconnect`; проверить тестами в `cargo test -p clex`
- [x] 3.2 Заменить в `clex/src/main.rs` команду `pair` на `connect` и `disconnect`, добавить автозапуск демона при `clex connect`, интерактивный `MultiSelect` сохраненных устройств и пункта `"+ Новое устройство..."` при `clex start` и `clex connect` (без имени), интерактивный выбор при `clex disconnect` и вывод читаемых имен и статуса подключения в `clex peers`; проверить `cargo test --workspace`
