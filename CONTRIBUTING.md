# Разработка YandexMusicRS

Репозиторий открыт. О проблемах безопасности сообщай по [инструкции](SECURITY.md). Перед отправкой диагностических материалов убирай личные данные и адреса с параметрами.

## Android

Основная платформа — ARM64. Команды для SDK, NDK, Rust и проверки APK собраны в [инструкции](docs/ANDROID.md#сборка). Сохраняй package name и совместимость настроек. У приложения отдельный Cargo.lock. Любые изменения общего ядра проверяй в обоих workspace.

Отдельно проверяй запуск, получение и потерю аудиофокуса, сворачивание, блокировку, восстановление после потери сети и пересоздания Activity. В отчёте укажи модель устройства либо образ эмулятора и версию Android. Для оценки звука, батареи и скорости нужны измерения на реальном аппарате.

## Подготовка десктопа

Нужен Rust 1.101 или новее. Используй тот же каталог проекта.

<details>
<summary><b>Windows</b></summary>

<br>

Нужны [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) с компонентом
«Разработка классических приложений на C++» (MSVC и Windows SDK: из SDK берётся `rc.exe` для значка
и описания exe).

</details>

<details>
<summary><b>Linux</b></summary>

<br>

Нужны компилятор C и заголовки библиотек.

Debian, Ubuntu, Mint:

```bash
sudo apt install build-essential pkg-config libasound2-dev libfontconfig1-dev libfreetype-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libx11-dev libx11-xcb-dev libxcursor-dev libxi-dev libxrandr-dev
```

Fedora:

```bash
sudo dnf install gcc gcc-c++ make pkgconf-pkg-config alsa-lib-devel fontconfig-devel freetype-devel wayland-devel libxkbcommon-devel libxkbcommon-x11-devel libX11-devel libXcursor-devel libXi-devel libXrandr-devel
```

Arch:

```bash
sudo pacman -S --needed base-devel alsa-lib fontconfig freetype2 wayland libxkbcommon libxkbcommon-x11 libx11 libxcursor libxi libxrandr
```

Пакеты собираются из готового бинарника: `cargo deb --no-build` ([cargo-deb](https://github.com/kornelski/cargo-deb)),
`cargo generate-rpm` ([cargo-generate-rpm](https://github.com/cat-in-136/cargo-generate-rpm)) и `tools/appimage.sh`.
При выборе системы сборки учитывай совместимость версии glibc.

</details>

<details>
<summary><b>Если Skia не скачивается</b></summary>

<br>

`skia-bindings` при сборке скачивает готовые бинарники Skia. Если не получается (корпоративный прокси,
ошибка curl), скачайте архив для своей системы с
[rust-skia/skia-binaries](https://github.com/rust-skia/skia-binaries/releases) и укажите путь:

```bash
SKIA_BINARIES_URL=file:///путь/к/skia.tar.gz cargo build --release
```

На Windows путь пишется как `file://C:/путь/к/skia.tar.gz`.

</details>

## Быстрый цикл

Релизный профиль собирается с LTO, первая сборка занимает 5–10 минут. Для работы есть профиль `fast`
и короткие команды:

```bash
cargo run-fast   # запустить приложение
cargo lint       # clippy по всему воркспейсу, предупреждения считаются ошибками
cargo tests      # тесты ядра и десктопа
```

Перед изменением проверь затронутые сценарии. Автоматическая публикация и GitHub Actions отключены.

Лог приложения пишется в `%APPDATA%\yamusic-rs\log.txt` (на Linux `~/.config/yamusic-rs/log.txt`),
в debug-сборке он дублируется в консоль.

## Где что лежит

| Папка | Что там |
| :--- | :--- |
| `crates/core` | Ядро без интерфейса: API Яндекса, звук, плеер, очередь, кэш, настройки. Его используют и десктоп, и Android. |
| `src/gui` | Связь окна с ядром: страницы, меню, модальные окна, состояние интерфейса. |
| `src/platform` | Системный слой: трей, медиаклавиши, MPRIS, автозапуск, хранение токена. |
| `ui` | Интерфейс на Slint. `classic*.slint` — классическое оформление. |
| `android` | Оболочка для Android поверх того же ядра. |
| `vendor` | Slint с нашими правками выделения текста, отличия — в `vendor/slint-1.19.1.patch`. |
| `tools` | Скрипты: снятие палитры и темы с оригинала, сборка AppImage и APK. |
| `packaging` | Ярлык и значки для Linux. |

Подробная карта модулей и путь данных от клика до звука — в [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).
Там же по шагам разобрано, [как добавить новую страницу](docs/ARCHITECTURE.md#новая-страница-от-запроса-до-экрана):
от запроса к Яндексу до компонента на экране.

Куда идти с типичными задачами:

- **Сломался запрос после обновления Яндекса** — `crates/core/src/api/client.rs` или разбор ответа
  в `crates/core/src/api/`.
- **Общая логика, расчёты, форматирование** — в ядро `crates/core` и обязательно с тестом. В `src/gui` остаётся
  только связь с окном.
- **Новый блок на главной** — тип блока в `crates/core/src/api/landing.rs`, компонент в `ui/landing.slint`.
- **Цвета и размеры темы** — `ui/theme.slint` и `crates/core/src/data/palette.rs` руками не правятся,
  их генерируют `tools/gen_theme.py` и `tools/gen_palette.py` из CSS оригинала.

## Как пишется код

Стиль — [Rust API Guidelines](https://rust-lang.github.io/api-guidelines/) и то, как написан соседний
код. Если в файле принято по-другому, делайте как в файле.

- **Без лишнего.** Никаких абстракций «на будущее», обёрток над одной функцией и проверок «на всякий
  случай». Чем меньше кода, тем лучше.
- **Ошибки** — через `Res<T> = Result<T, String>` и `?`. Текст ошибки короткий, по-русски, без точки
  в конце: `"нет токена"`.
- **Типы:** `enum` вместо пары `bool`, `&str` и `&[T]` в аргументах, поток вместо чтения файла целиком.
- **Комментарии** — по [нормам Rust](https://doc.rust-lang.org/rustdoc/how-to-write-documentation.html), но по-русски и без воды.
- **Интерфейс** обращается к пользователю на «вы», тексты берутся из словарей оригинала, где они есть.
- **Зависимости** добавляются только при настоящей необходимости: каждая видна в размере exe.

## Изменения интерфейса

К описанию правки приложи обезличенные снимки до и после в одной теме и при одинаковом размере окна. Проверь доступность элементов при повороте, с жестовой и кнопочной навигацией, на узком экране.

## Сборки

В `main` храним код и [общий список изменений](CHANGELOG.md). Ветка [releases](https://github.com/ExtraTools/YandexMusicRS/tree/releases) содержит архив и `SHA256SUMS`. Новую версию добавляй в архив отдельным коммитом. Загружай в GitHub Releases только APK и, если доступен, патч с предыдущей версии.

Для публикации подготовь черновик с тегом `vX.Y-buildN` или `vX.Y.Z-buildN` на коммите исходников. Запусти [прикрепление файлов](https://github.com/ExtraTools/YandexMusicRS/actions/workflows/attach-apks.yml) из `main` с SHA архива и числовым ID черновика. Перед публикацией проверь контрольные суммы и тег. В описании оставь раздел `## Что нового` с 1–4 пунктами до 120 символов без ссылок. Их показывает приложение.

Не включай в Git ключи, пароли и локальную конфигурацию. Перед выпуском сверь версию и package name, проверь подпись по известному отпечатку. Не заменяй ранее выпущенные файлы отладочной сборкой.

Участвуя в проекте, вы соглашаетесь с [правилами общения](CODE_OF_CONDUCT.md), а ваш код выходит
под лицензией проекта, [GNU GPL 3.0](LICENSE).
