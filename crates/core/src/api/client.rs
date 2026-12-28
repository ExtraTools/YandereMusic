//! HTTP-клиент API Яндекс Музыки: заголовки, подписи запросов, потоки скачивания.

use base64::Engine as _;
use hmac::{Hmac, KeyInit, Mac};
use md5::{Digest, Md5};
use reqwest::blocking::{Client, RequestBuilder};
use reqwest::Method;
use serde_json::Value;
use sha2::Sha256;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::types::{s, str_of, Account, Res};

/// Адрес API Музыки.
pub const API_BASE: &str = "https://api.music.yandex.net";

/// OAuth-приложение Яндекс Музыки для Android: вход по коду устройства на ya.ru/device.
pub const OAUTH_CLIENT_ID: &str = "23cabbbdc6cd418abb4b39c32c41195d";
pub const OAUTH_CLIENT_SECRET: &str = "53bc75238f0c4d08a118e51fe9203300";
pub const OAUTH_BASE: &str = "https://oauth.yandex.ru";

/// Соль ссылки на mp3 из download-info.
pub const MP3_SALT: &str = "XGRlBW9FXlekgbPrRHuSiA";
/// Ключ подписи запросов get-file-info и текстов песен.
pub const SIGN_KEY: &str = "p93jhgh689SBReK6ghtw62";

/// Заголовок клиента для старых методов (стрим, лайки, очередь).
pub const ANDROID_CLIENT: &str = "YandexMusicAndroid/24023621";
/// Версия десктопного клиента, если официальное приложение не установлено.
const DESKTOP_VERSION_FALLBACK: &str = "5.126.1";

/// Ошибка `download_to`, когда загрузку остановили.
pub const STOPPED: &str = "остановлено";
const STREAM_TIMEOUT: Duration = Duration::from_secs(30);

/// Качество звука из настроек: 0 превосходное, 1 оптимальное, 2 экономичное.
pub static QUALITY: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Включён классический интерфейс: «Моя музыка» грузится целиком, у исполнителя десять популярных треков.
pub static CLASSIC: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

static LANG: std::sync::RwLock<String> = std::sync::RwLock::new(String::new());

/// Язык ответов сервера (названия блоков, описания).
pub fn set_lang(l: &str) {
    *LANG.write().unwrap() = l.to_string();
}

pub(super) fn lang() -> String {
    let l = LANG.read().unwrap();
    if l.is_empty() { "ru".into() } else { l.clone() }
}

/// Заголовок десктопного клиента для лендингов и блоков.
pub fn desktop_client() -> &'static str {
    static CLIENT: OnceLock<String> = OnceLock::new();
    CLIENT.get_or_init(|| {
        let version = crate::data::assets::Asar::open()
            .and_then(|mut a| a.read("package.json"))
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v.get("version")?.as_str().map(String::from))
            .filter(|v| v.chars().all(|c| c.is_ascii_digit() || c == '.'))
            .unwrap_or_else(|| DESKTOP_VERSION_FALLBACK.to_string());
        format!("YandexMusicDesktopAppWindows/{version}")
    })
}

/// Версия Android-клиента 2026.11.2: под неё сервер отдаёт нынешние страницы.
#[cfg(target_os = "android")]
pub const ANDROID_APP_CLIENT: &str = "YandexMusicAndroid/24026572";

#[cfg(target_os = "android")]
pub fn mobile_device_header() -> &'static str {
    static HEADER: OnceLock<String> = OnceLock::new();
    HEADER.get_or_init(|| device_header().replace("os=win32; os_version=", "os=Android; os_version=15"))
}

/// Заголовок `X-Yandex-Music-Device` в формате десктопного клиента.
pub fn device_header() -> &'static str {
    static HEADER: OnceLock<String> = OnceLock::new();
    HEADER.get_or_init(|| {
        let id = super::auth::device_id();
        let uuid = format!("{}-{}-{}-{}-{}", &id[..8], &id[8..12], &id[12..16], &id[16..20], &id[20..32]);
        let device: String = Sha256::digest(id.as_bytes()).iter().map(|x| format!("{x:02x}")).collect();
        format!("manufacturer=; model=; uuid={uuid}; os=win32; os_version=; device_id={device}; clid=0")
    })
}

/// Токен уходит только по https и только на хосты Яндекса.
pub fn token_allowed(url: &reqwest::Url) -> bool {
    if url.scheme() != "https" {
        return false;
    }
    url.username().is_empty() && url.password().is_none() && url.host_str().is_some_and(yandex_host)
}

pub(super) fn yandex_host(host: &str) -> bool {
    matches!(host, "yandex.ru" | "yandex.net") || host.ends_with(".yandex.ru") || host.ends_with(".yandex.net")
}

/// Адрес, безопасный для открытия в системном браузере (только https с хостом без логина).
pub fn browser_url(url: &str) -> Option<String> {
    let u = reqwest::Url::parse(url.trim()).ok()?;
    let ok = u.scheme() == "https" && u.host_str().is_some_and(|h| !h.is_empty()) && u.username().is_empty() && u.password().is_none();
    ok.then(|| u.to_string())
}

pub(super) fn now() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

/// Время для фидбека сессий — ISO 8601 в UTC, как `new Date().toISOString()`.
pub fn iso_now() -> String {
    let d = now();
    let secs = d.as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Дата из числа дней с 1970-01-01 (алгоритм civil_from_days).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        d.subsec_millis()
    )
}

pub(super) fn sign(msg: &str) -> Res<String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(SIGN_KEY.as_bytes()).map_err(|e| e.to_string())?;
    mac.update(msg.as_bytes());
    Ok(base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes()))
}

/// Ошибки reqwest могут включать URL с параметрами запроса. Для журнала и UI оставляем тип ошибки.
pub(super) fn network_error(error: reqwest::Error) -> String {
    format!("сеть: {}", error_kind(&error))
}

fn error_kind(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "сервер не ответил вовремя"
    } else if error.is_connect() {
        "не удалось установить соединение"
    } else if error.is_body() || error.is_decode() {
        "не удалось прочитать ответ сервера"
    } else {
        "ошибка запроса"
    }
}

/// Время до заголовков. В журнал не попадают ни сам запрос, ни тело ответа.
fn request(rb: RequestBuilder, class: &'static str) -> Res<reqwest::blocking::Response> {
    let start = std::time::Instant::now();
    let result = rb.send();
    // Не копируем путь. Только известное семейство методов, без
    // параметров поиска, имён, токенов, идентификаторов и хостов.
    let class = match &result {
        Ok(resp) if class == "API" => match resp.url().path().trim_start_matches('/').split('/').next() {
            Some("account" | "accounts") => "API аккаунта",
            Some("search" | "search-history") => "API поиска",
            Some("rotor") => "API волны",
            Some("tracks" | "get-file-info") => "API треков",
            Some("users" | "pins" | "library") => "API коллекции",
            Some("albums" | "artists" | "playlists") => "API каталога",
            Some("landing3" | "landing-blocks") => "API рекомендаций",
            _ => class,
        },
        _ => class,
    };
    crate::diagnostics::http(
        class,
        result.as_ref().map(|r| r.status().as_u16()).map_err(error_kind),
        start.elapsed(),
    );
    result.map_err(network_error)
}

pub(crate) fn read_text(response: reqwest::blocking::Response, limit: u64) -> Res<String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    response.take(limit + 1).read_to_end(&mut bytes).map_err(|_| "сеть: чтение ответа прервано")?;
    if bytes.len() as u64 > limit {
        return Err("слишком большой ответ сервера".into());
    }
    String::from_utf8(bytes).map_err(|_| "ошибка кодировки ответа".into())
}

fn xml_tag<'a>(xml: &'a str, name: &str) -> Res<&'a str> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = xml.find(&open).ok_or(format!("нет <{name}> в download-info"))? + open.len();
    let end = xml[start..].find(&close).ok_or(format!("нет </{name}>"))? + start;
    Ok(&xml[start..end])
}

/// Прямая ссылка `get-mp3` из XML download-info.
fn direct_mp3(xml: &str) -> Res<String> {
    let host = xml_tag(xml, "host")?;
    let path = xml_tag(xml, "path")?;
    let ts = xml_tag(xml, "ts")?;
    let sg = xml_tag(xml, "s")?;
    let digest = Md5::digest(format!("{MP3_SALT}{}{sg}", path.get(1..).unwrap_or("")).as_bytes());
    let hash: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("https://{host}/get-mp3/{hash}/{ts}{path}"))
}

/// Для сохранения подходят только полные MP3 с известным битрейтом нужного профиля.
/// Правила стриминга (включая доступные по подписке фрагменты) остаются отдельными.
fn download_variant(arr: &[Value], quality: u8) -> Option<&Value> {
    let bitrate = |v: &&Value| v["bitrateInKbps"].as_u64().unwrap_or_default();
    let max = if quality == 1 { 192 } else { 320 };
    let variants = arr.iter().filter(|v| v["codec"] == "mp3"
        && !v.get("preview").is_some_and(|p| p != false)
        && (1..=max).contains(&bitrate(v)));
    if quality == 2 { variants.min_by_key(bitrate) } else { variants.max_by_key(bitrate) }
}

/// Какой вариант download-info уже играет: докачка ищет его, а не выбирает качество заново.
#[derive(PartialEq, Eq)]
struct VariantKey {
    codec: String,
    bitrate: u64,
    preview: bool,
}

fn variant_key(x: &Value) -> VariantKey {
    VariantKey {
        codec: x.get("codec").and_then(|c| c.as_str()).unwrap_or("mp3").to_string(),
        bitrate: x.get("bitrateInKbps").and_then(|b| b.as_u64()).unwrap_or(0),
        preview: x.get("preview").is_some_and(|p| p != false),
    }
}

fn find_variant<'a>(arr: &'a [Value], key: &VariantKey) -> Option<&'a Value> {
    arr.iter().find(|x| variant_key(x) == *key)
}

/// Вариант под текущее качество: 0 — максимальный mp3, 1 — mp3 до 192, 2 — минимальный mp3.
fn pick_variant(arr: &[Value], quality: u8) -> Option<&Value> {
    let rank = |x: &&Value| {
        (
            !x.get("preview").and_then(|p| p.as_bool()).unwrap_or(false),
            x.get("bitrateInKbps").and_then(|b| b.as_u64()).unwrap_or(0),
        )
    };
    let mp3 = || arr.iter().filter(|x| x.get("codec").and_then(|c| c.as_str()) == Some("mp3"));
    let full = |x: &&Value| !x.get("preview").and_then(|p| p.as_bool()).unwrap_or(false);
    let bitrate = |x: &&Value| x.get("bitrateInKbps").and_then(|b| b.as_u64()).unwrap_or(0);
    match quality {
        2 => mp3().filter(full).min_by_key(bitrate),
        1 => mp3().filter(full).filter(|x| bitrate(x) <= 192).max_by_key(bitrate),
        _ => None,
    }
    .or_else(|| mp3().max_by_key(rank))
    .or_else(|| arr.iter().max_by_key(rank))
}

/// Прямая ссылка на аудио и его формат («MP3 320»).
pub struct StreamUrl {
    pub url: String,
    pub format: String,
    again: Again,
}

impl StreamUrl {
    // Короткие фрагменты не должны заменять полные записи и наоборот.
    pub(crate) fn cache_variant(&self) -> Option<String> {
        match &self.again {
            Again::Variant(key) if !key.preview => Some(format!("{}-{}", key.codec, key.bitrate)),
            Again::File { codec, bitrate, preview: false, .. } => Some(format!("{codec}-{bitrate}")),
            _ => None,
        }
    }

    pub(crate) fn expects_flac(&self) -> bool {
        let codec = match &self.again {
            Again::Variant(key) => &key.codec,
            Again::File { codec, .. } => codec,
        };
        codec.eq_ignore_ascii_case("flac") || codec.eq_ignore_ascii_case("flac-mp4")
    }
}

enum Again {
    /// Тот же вариант download-info.
    Variant(VariantKey),
    /// get-file-info с тем же качеством и одним кодеком.
    File { quality: &'static str, codec: String, bitrate: u64, preview: bool },
}

/// Ответ `account/experiments/details` → имена экспериментов с группой `on`.
fn experiments_on(v: &Value) -> std::collections::HashSet<String> {
    v.as_object()
        .map(|m| m.iter().filter(|(_, e)| e.get("group").and_then(|g| g.as_str()) == Some("on")).map(|(k, _)| k.clone()).collect())
        .unwrap_or_default()
}

#[derive(Clone)]
pub struct Api {
    #[cfg(test)]
    test_base: Option<String>,
    pub(super) http: Client,
    stream_http: Client,
    token: String,
}

impl Api {
    pub fn new(token: &str) -> Self {
        // Клиенты не хранят авторизацию и cookie. Заголовок с токеном
        // создаётся для конкретного запроса. Движок, страницы и новая
        // Activity могут использовать одни пулы соединений в этом процессе.
        #[cfg(target_os = "android")]
        let (http, stream_http) = {
            static POOLS: OnceLock<(Client, Client)> = OnceLock::new();
            POOLS.get_or_init(Self::clients).clone()
        };
        #[cfg(not(target_os = "android"))]
        let (http, stream_http) = Self::clients();
        Api {
            http,
            stream_http,
            token: token.trim().to_string(),
            #[cfg(test)]
            test_base: None,
        }
    }

    /// В очереди остаётся только непрозрачная метка входа. Для чтения
    /// сохранённых задач не нужен запрос к серверу или расшифровка токена на диске.
    pub fn download_scope(&self) -> Option<String> {
        if self.token.is_empty() { return None; }
        let mut digest = Sha256::new();
        // Формат ключа незавершённых очередей до 2.3. Смена метки лишит
        // пользователя возможности продолжить скачивание после обновления.
        digest.update(b"YandereMusic/downloads/v1");
        digest.update(self.token.as_bytes());
        Some(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest.finalize()))
    }

    /// Отдельный пул загрузки не заимствует мобильные соединения плеера.
    /// При пропаже адреса Wi-Fi сокет не сможет перейти на сотовую сеть.
    pub fn on_wifi(&self, address: std::net::IpAddr) -> Res<Self> {
        let http = Self::api_builder().timeout(STREAM_TIMEOUT).local_address(address).build().map_err(network_error)?;
        Ok(Self { stream_http: http.clone(), http, token: self.token.clone(), #[cfg(test)] test_base: self.test_base.clone() })
    }

    fn api_builder() -> reqwest::blocking::ClientBuilder {
        crate::http_builder()
            .timeout(Duration::from_secs(120))
            .connect_timeout(Duration::from_secs(10))
            .user_agent("Yandex-Music-API")
            .gzip(true)
    }

    fn clients() -> (Client, Client) {
        let http = Self::api_builder()
            .build()
            .expect("http client");
        let stream_http = crate::http_builder()
            .timeout(STREAM_TIMEOUT)
            .connect_timeout(Duration::from_secs(10))
            .user_agent("Yandex-Music-API")
            .build()
            .expect("stream http client");
        (http, stream_http)
    }

    #[cfg(test)]
    pub(crate) fn local_server(base: String) -> Self {
        Self::local_server_with_stream_timeout(base, Duration::from_secs(5))
    }

    #[cfg(test)]
    fn local_server_with_stream_timeout(base: String, timeout: Duration) -> Self {
        Self {
            test_base: Some(base),
            http: crate::http_builder().no_proxy().timeout(Duration::from_secs(5)).build().unwrap(),
            stream_http: crate::http_builder().no_proxy().timeout(timeout).build().unwrap(),
            token: String::new(),
        }
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    /// Запрос к API или по адресу из ответа сервера.
    pub(super) fn req(&self, method: Method, path_or_url: &str) -> RequestBuilder {
        self.req_as(method, path_or_url, ANDROID_CLIENT)
    }

    /// Запрос от имени десктопного клиента, с теми же заголовками, что у оригинала.
    pub(super) fn desktop_req(&self, method: Method, path: &str) -> RequestBuilder {
        self.req_as(method, path, desktop_client())
            .header("X-Yandex-Music-Device", device_header())
            .header("X-Yandex-Music-Without-Invocation-Info", "1")
    }

    fn req_as(&self, method: Method, path_or_url: &str, client: &str) -> RequestBuilder {
        let url = if path_or_url.starts_with("https://") || path_or_url.starts_with("http://") {
            path_or_url.to_string()
        } else {
            let base = API_BASE;
            #[cfg(test)]
            let base = self.test_base.as_deref().unwrap_or(base);
            format!("{base}{path_or_url}")
        };
        let trusted = reqwest::Url::parse(&url).is_ok_and(|u| token_allowed(&u));
        let mut rb = self
            .http
            .request(method, url)
            .header("X-Yandex-Music-Client", client)
            .header("Accept-Language", lang());
        if trusted && !self.token.is_empty() {
            rb = rb.header("Authorization", format!("OAuth {}", self.token));
        }
        rb
    }

    pub(super) fn send_text(&self, rb: RequestBuilder) -> Res<(reqwest::StatusCode, String)> {
        let resp = request(rb, "API")?;
        let status = resp.status();
        let start = std::time::Instant::now();
        let text = read_text(resp, 32 << 20).inspect_err(|_| {
            crate::diagnostics::error("API", "Чтение ответа", &[("HTTP", status.as_u16() as u64)]);
        })?;
        crate::diagnostics::detail("API", "Получен ответ", &[
            ("Байт", text.len() as u64), ("Чтение мс", start.elapsed().as_millis() as u64),
        ]);
        Ok((status, text))
    }

    /// Запрос к API, возвращает поле `result`.
    pub(super) fn send(&self, rb: RequestBuilder) -> Res<Value> {
        let (status, text) = self.send_text(rb)?;
        if !status.is_success() {
            if status.as_u16() == 401 || status.as_u16() == 403 {
                return Err(format!("нет доступа (HTTP {status}) — токен не подошёл или истёк."));
            }
            return Err(format!("HTTP {status}"));
        }
        let v: Value = serde_json::from_str(&text).map_err(|_| {
            crate::diagnostics::error("API", "Некорректный JSON", &[("HTTP", status.as_u16() as u64)]);
            format!("неверный ответ сервера (HTTP {status})")
        })?;
        Ok(v.get("result").cloned().unwrap_or(Value::Null))
    }

    pub(super) fn get(&self, path: &str, query: &[(&str, &str)]) -> Res<Value> {
        self.send(self.req(Method::GET, path).query(query))
    }

    /// Блоки лендингов отвечают так же, как официальному приложению для Windows.
    #[cfg(not(target_os = "android"))]
    pub fn get_raw(&self, path: &str) -> Res<Value> {
        self.send_raw(self.desktop_req(Method::GET, path))
    }

    /// На телефоне блоки как у мобильного клиента: сервер собирает страницы по его версии.
    #[cfg(target_os = "android")]
    pub fn get_raw(&self, path: &str) -> Res<Value> {
        self.send_raw(self.mobile_get(path))
    }

    #[cfg(target_os = "android")]
    fn mobile_get(&self, path: &str) -> RequestBuilder {
        self.req_as(Method::GET, path, ANDROID_APP_CLIENT)
            .header("X-Yandex-Music-Device", mobile_device_header())
    }

    #[cfg(target_os = "android")]
    pub(super) fn collection_get(&self, path: &str) -> Res<Value> {
        self.send_raw(self.mobile_get(path).timeout(Duration::from_secs(10)))
    }

    pub fn post_raw(&self, path: &str, body: &Value) -> Res<Value> {
        self.send_raw(self.desktop_req(Method::POST, path).json(body))
    }

    pub(super) fn send_raw(&self, rb: RequestBuilder) -> Res<Value> {
        let (status, text) = self.send_text(rb)?;
        if !status.is_success() {
            return Err(format!("HTTP {status}"));
        }
        let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        Ok(v.get("result").cloned().unwrap_or(v))
    }

    /// Настройки аккаунта: `aiContentReductionEnabled` и прочее.
    pub fn account_settings(&self) -> Res<Value> {
        self.send(self.req(Method::GET, "/account/settings").timeout(Duration::from_secs(12)))
    }

    pub fn set_account_setting(&self, key: &str, value: &str) -> Res<()> {
        self.send(self.req(Method::POST, "/account/settings").form(&[(key, value)])).map(|_| ())
    }

    pub fn account(&self) -> Res<Account> {
        let v = self.send(self.req(Method::GET, "/account/status").timeout(Duration::from_secs(12)))?;
        let acc = v.get("account").ok_or("в ответе нет account")?;
        let uid = s(acc.get("uid")).ok_or("Яндекс не узнал токен — нужно войти заново")?;
        Ok(Account {
            uid,
            login: str_of(acc, "login"),
            has_plus: v.pointer("/plus/hasPlus").and_then(|x| x.as_bool()).unwrap_or(false),
        })
    }

    /// Имя для показа и ссылка на аватар 100×100.
    pub fn about(&self) -> Res<(String, Option<String>)> {
        let v = self.send(self.req(Method::GET, "/account/about").timeout(Duration::from_secs(12)))?;
        let name = s(v.get("publicName")).filter(|n| !n.is_empty()).unwrap_or_else(|| str_of(&v, "login"));
        let avatar = s(v.get("avatarId")).map(|id| format!("https://avatars.yandex.net/get-yapic/{id}/islands-retina-50"));
        Ok((name, avatar))
    }

    /// Включённые серверные эксперименты оригинала (`account/experiments/details`).
    pub fn experiments_on(&self) -> Res<std::collections::HashSet<String>> {
        let v = self.get_raw("/account/experiments/details")?;
        Ok(experiments_on(&v))
    }

    // ---------- аудио ----------

    /// Что играть и его формат («FLAC», «MP3 320»). При «Превосходном» качестве — lossless.
    pub(crate) fn stream_url(&self, track_id: &str, quality: u8) -> Res<StreamUrl> {
        if quality == 0 {
            match self.file_details(track_id, "lossless", "flac-mp4,flac") {
                Ok((codec, url, bitrate, preview)) if codec.starts_with("flac") => {
                    return Ok(StreamUrl { url, format: "FLAC".into(), again: Again::File { quality: "lossless", codec, bitrate, preview } });
                }
                Ok(_) => {}
                Err(e) => crate::config::log(format!("flac {track_id}: {e}")),
            }
        }
        self.mp3_url(track_id, quality)
    }

    /// Прямая ссылка на mp3 и его формат («MP3 320»): сначала download-info, потом get-file-info.
    pub(crate) fn mp3_url(&self, track_id: &str, quality: u8) -> Res<StreamUrl> {
        match self.stream_url_legacy(track_id, quality) {
            Ok(u) => Ok(u),
            Err(e1) => self
                .file_details(track_id, "nq", "mp3,aac,he-aac")
                .map(|(codec, url, bitrate, preview)| StreamUrl {
                    format: codec.replace("he-", "HE-").to_uppercase(),
                    url,
                    again: Again::File { quality: "nq", codec, bitrate, preview },
                })
                .map_err(|e2| format!("download-info: {e1}; get-file-info: {e2}")),
        }
    }

    /// Новая подпись того же файла, что у `link`.
    pub fn stream_again(&self, track_id: &str, link: &StreamUrl) -> Res<String> {
        match &link.again {
            Again::Variant(key) => {
                let v = self.get(&format!("/tracks/{track_id}/download-info"), &[])?;
                let arr = v.as_array().ok_or("пустой download-info")?;
                let pick = find_variant(arr, key).ok_or("вариант файла больше не отдаётся")?;
                let info_url = pick.get("downloadInfoUrl").and_then(|u| u.as_str()).ok_or("нет downloadInfoUrl")?;
                self.mp3_from_info(info_url)
            }
            Again::File { quality, codec, bitrate, preview } => {
                let codecs = if codec.is_empty() { "mp3,aac,he-aac" } else { codec.as_str() };
                let (got, url, rate, partial) = self.file_details(track_id, quality, codecs)?;
                if partial != *preview || rate != *bitrate {
                    return Err("вариант аудиофайла изменился".into());
                }
                if !codec.is_empty() && !got.eq_ignore_ascii_case(codec) {
                    return Err(format!("докачка получила кодек {got}"));
                }
                Ok(url)
            }
        }
    }

    /// Lossless без шифрования есть только как FLAC в MP4. None — у трека нет FLAC.
    pub fn flac_url(&self, track_id: &str) -> Res<Option<String>> {
        let (codec, url, _, preview) = self.file_details(track_id, "lossless", "flac-mp4,flac")?;
        Ok((!preview && matches!(codec.as_str(), "flac" | "flac-mp4")).then_some(url))
    }

    pub(crate) fn download_mp3(&self, track_id: &str, quality: u8) -> Res<String> {
        let legacy = || -> Res<String> {
            let v = self.get(&format!("/tracks/{track_id}/download-info"), &[])?;
            let pick = download_variant(v.as_array().ok_or("пустой download-info")?, quality)
                .ok_or("нет полного MP3 нужного качества")?;
            self.mp3_from_info(pick["downloadInfoUrl"].as_str().ok_or("нет downloadInfoUrl")?)
        };
        match legacy() {
            Ok(url) => Ok(url),
            Err(e) if e.starts_with("нет доступа") => Err(e),
            Err(_) => {
                let (codec, url, bitrate, preview) = self.file_details(track_id, "nq", "mp3")?;
                let valid_rate = if quality == 1 { (1..=192).contains(&bitrate) } else { bitrate <= 320 };
                if preview || codec != "mp3" || !valid_rate {
                    return Err("нет полного MP3 нужного качества".into());
                }
                Ok(url)
            }
        }
    }

    fn stream_url_legacy(&self, track_id: &str, quality: u8) -> Res<StreamUrl> {
        let v = self.get(&format!("/tracks/{track_id}/download-info"), &[])?;
        let arr = v.as_array().ok_or("пустой download-info")?;
        let pick = pick_variant(arr, quality).ok_or("нет вариантов загрузки")?;
        let key = variant_key(pick);
        let codec = key.codec.to_uppercase();
        let format = match key.bitrate {
            0 => codec,
            kbps => format!("{codec} {kbps}"),
        };
        let info_url = pick.get("downloadInfoUrl").and_then(|u| u.as_str()).ok_or("нет downloadInfoUrl")?;
        Ok(StreamUrl { url: self.mp3_from_info(info_url)?, format, again: Again::Variant(key) })
    }

    /// XML одного варианта download-info → прямая ссылка.
    fn mp3_from_info(&self, info_url: &str) -> Res<String> {
        if !reqwest::Url::parse(info_url).is_ok_and(|u| token_allowed(&u)) {
            return Err("download-info: адрес не на сервере Яндекса".into());
        }
        let (status, xml) = self.send_text(self.req(Method::GET, info_url))?;
        if !status.is_success() {
            return Err(format!("download-info HTTP {status}"));
        }
        direct_mp3(&xml)
    }

    /// Кодек и ссылка из get-file-info.
    fn file_details(&self, track_id: &str, quality: &str, codecs: &str) -> Res<(String, String, u64, bool)> {
        let ts = now().as_secs().to_string();
        let transports = "raw";
        let mut sg = sign(&format!("{ts}{track_id}{quality}{codecs}{transports}").replace(',', ""))?;
        sg.pop();
        let v = self.get(
            "/get-file-info",
            &[
                ("ts", ts.as_str()),
                ("trackId", track_id),
                ("quality", quality),
                ("codecs", codecs),
                ("transports", transports),
                ("sign", sg.as_str()),
            ],
        )?;
        let di = v.get("downloadInfo").ok_or("нет downloadInfo")?;
        let url = di
            .get("url")
            .and_then(|u| u.as_str())
            .or_else(|| di.get("urls")?.get(0)?.as_str())
            .ok_or("нет url в downloadInfo")?;
        let preview = di.get("preview").is_some_and(|p| p != false);
        let bitrate = di.get("bitrateInKbps").or_else(|| di.get("bitrate")).and_then(Value::as_u64).unwrap_or_default();
        Ok((str_of(di, "codec"), url.to_string(), bitrate, preview))
    }

    /// Скачать файл потоком на диск; поднятый `stop` прерывает загрузку на следующем куске.
    pub fn download_to(&self, url: &str, path: &std::path::Path, stop: &std::sync::atomic::AtomicBool) -> Res<u64> {
        use std::io::{Read as _, Write as _};
        if stop.load(std::sync::atomic::Ordering::Acquire) { return Err(STOPPED.into()); }
        // Как и у плеера, таймаут ограничивает простой чтения, а не весь
        // большой FLAC. При обрыве не ждём двухминутный таймаут обычного API.
        let mut resp = request(self.stream_http.get(url).header(reqwest::header::ACCEPT_ENCODING, "identity"), "Файл")?;
        if resp.status() != reqwest::StatusCode::OK {
            return Err(format!("HTTP {}", resp.status()));
        }
        if stop.load(std::sync::atomic::Ordering::Acquire) { return Err(STOPPED.into()); }
        let expected = resp.content_length();
        let mut f = std::fs::File::create(path).map_err(|e| format!("файл: {e}"))?;
        let mut buf = vec![0u8; 64 * 1024];
        let mut n = 0u64;
        loop {
            if stop.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(STOPPED.into());
            }
            let k = resp.read(&mut buf).map_err(|_| "загрузка прервалась")?;
            if k == 0 {
                break;
            }
            f.write_all(&buf[..k]).map_err(|e| format!("файл: {e}"))?;
            n += k as u64;
        }
        if stop.load(std::sync::atomic::Ordering::Acquire) { return Err(STOPPED.into()); }
        f.sync_all().map_err(|e| format!("файл: {e}"))?;
        if expected.is_some_and(|e| e != n) {
            return Err(format!("загрузка оборвалась: {n} из {} байт", expected.unwrap_or(0)));
        }
        Ok(n)
    }

    /// Открыть аудио с байта `from` с таймаутом простоя чтения `STREAM_TIMEOUT`.
    pub fn open_from(&self, url: &str, from: u64) -> Res<reqwest::blocking::Response> {
        let mut req = self.stream_http.get(url).header(reqwest::header::ACCEPT_ENCODING, "identity");
        if from > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={from}-"));
        }
        let resp = request(req, "Аудио")?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status()));
        }
        if from > 0 && resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
            return Err("сервер не отдаёт файл с середины".into());
        }
        Ok(resp)
    }

    pub(crate) fn download_art(&self, url: &str) -> Option<Vec<u8>> {
        crate::data::images::fetch(&self.http, url)
    }

    pub fn fetch_bytes(&self, url: &str) -> Res<Vec<u8>> {
        let resp = request(self.http.get(url), "Ресурс")?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status()));
        }
        resp.bytes().map(|b| b.to_vec()).map_err(network_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn browser_urls() {
        assert_eq!(browser_url("https://music.yandex.ru/promo").as_deref(), Some("https://music.yandex.ru/promo"));
        assert!(browser_url(" https://github.com/a/b/releases/tag/v1.2.0 ").is_some());
        assert!(browser_url("http://music.yandex.ru/").is_none());
        assert!(browser_url("file:///C:/Windows/System32/calc.exe").is_none());
        assert!(browser_url(r"\\evil.com\share\x.exe").is_none());
        assert!(browser_url("ms-msdt:/id PCWDiagnostic").is_none());
        assert!(browser_url("search-ms:query=x").is_none());
        assert!(browser_url("javascript:alert(1)").is_none());
        assert!(browser_url("httpx://music.yandex.ru/").is_none());
        assert!(browser_url("https://music.yandex.ru@evil.com/").is_none());
        assert!(browser_url("").is_none());
    }

    #[test]
    fn hosts() {
        let ok = |s: &str| token_allowed(&reqwest::Url::parse(s).unwrap());
        assert!(ok("https://api.music.yandex.net/account/status"));
        assert!(ok("https://storage.mds.yandex.net/download-info/1"));
        assert!(!ok("http://api.music.yandex.net/"));
        assert!(!ok("https://evil.com/yandex.net"));
        assert!(!ok("https://yandex.net.evil.com/"));
        assert!(!ok("https://notyandex.ru/"));
    }

    #[test]
    fn experiments_on_are_those_in_group_on() {
        let v = json!({
            "WebNextWaveLikesAndShares": { "group": "on", "value": { "title": "on" } },
            "WebNextVibeDescription": { "group": "default", "value": { "title": "default" } },
            "WebNextOther": { "value": { "title": "on" } }
        });
        let on = experiments_on(&v);
        assert!(on.contains("WebNextWaveLikesAndShares"));
        assert_eq!(on.len(), 1);
        assert!(experiments_on(&json!([])).is_empty());
    }

    fn variants() -> Vec<Value> {
        vec![
            json!({"codec": "mp3", "bitrateInKbps": 320, "preview": true, "downloadInfoUrl": "https://storage.mds.yandex.net/preview"}),
            json!({"codec": "mp3", "bitrateInKbps": 64, "preview": false, "downloadInfoUrl": "https://storage.mds.yandex.net/low"}),
            json!({"codec": "mp3", "bitrateInKbps": 192, "preview": false, "downloadInfoUrl": "https://storage.mds.yandex.net/mid"}),
            json!({"codec": "mp3", "bitrateInKbps": 320, "preview": false, "downloadInfoUrl": "https://storage.mds.yandex.net/high"}),
        ]
    }

    #[test]
    fn download_rejects_preview_unknown_codec_and_excess_bitrate() {
        let mut arr = variants();
        arr.push(json!({"codec":"aac", "bitrateInKbps": 192}));
        arr.push(json!({"codec":"mp3", "bitrateInKbps": 0}));
        arr.push(json!({"codec":"mp3", "bitrateInKbps": 500}));
        for (profile, kbps) in [(0, 320), (1, 192), (2, 64)] {
            assert_eq!(download_variant(&arr, profile).unwrap()["bitrateInKbps"], kbps);
        }
        arr.drain(1..3);
        assert!(download_variant(&arr, 1).is_none());
        arr.remove(1);
        assert!(download_variant(&arr, 0).is_none());
    }

    #[test]
    fn quality_picks_bitrate_and_resume_keeps_that_variant() {
        let arr = variants();
        assert_eq!(pick_variant(&arr, 0).unwrap()["downloadInfoUrl"], "https://storage.mds.yandex.net/high");
        assert_eq!(pick_variant(&arr, 1).unwrap()["downloadInfoUrl"], "https://storage.mds.yandex.net/mid");
        assert_eq!(pick_variant(&arr, 2).unwrap()["downloadInfoUrl"], "https://storage.mds.yandex.net/low");
        let key = variant_key(pick_variant(&arr, 0).unwrap());
        let later = [
            json!({"codec": "mp3", "bitrateInKbps": 64, "preview": false, "downloadInfoUrl": "https://storage.mds.yandex.net/low-2"}),
            json!({"codec": "mp3", "bitrateInKbps": 320, "preview": false, "downloadInfoUrl": "https://storage.mds.yandex.net/high-2"}),
            json!({"codec": "aac", "bitrateInKbps": 320, "preview": false, "downloadInfoUrl": "https://storage.mds.yandex.net/aac"}),
        ];
        let again = find_variant(&later, &key).unwrap();
        assert_eq!(again["bitrateInKbps"], 320);
        assert_eq!(again["codec"], "mp3");
        assert_eq!(pick_variant(&later, 2).unwrap()["downloadInfoUrl"], "https://storage.mds.yandex.net/low-2");
        assert!(find_variant(&later[..1], &key).is_none());
    }

    #[test]
    fn direct_mp3_keeps_host_path_and_ts() {
        let xml = "<download-info><host>storage.mds.yandex.net</host><path>/x/y</path><ts>1700000000</ts><s>abc</s></download-info>";
        let url = direct_mp3(xml).unwrap();
        assert!(url.starts_with("https://storage.mds.yandex.net/get-mp3/"), "{url}");
        assert!(url.ends_with("/1700000000/x/y"), "{url}");
        assert_eq!(url, direct_mp3(xml).unwrap());
    }

    #[test]
    fn open_from_keeps_streaming_past_timeout() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = server.local_addr().unwrap();
        let h = std::thread::spawn(move || {
            let (mut sock, _) = server.accept().unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 256];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = sock.read(&mut buf).unwrap();
                if n == 0 { break; }
                request.extend_from_slice(&buf[..n]);
            }
            sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\n").unwrap();
            for b in b"abcdef" {
                std::thread::sleep(Duration::from_millis(80));
                sock.write_all(&[*b]).unwrap();
                sock.flush().unwrap();
            }
        });
        let api = Api::local_server_with_stream_timeout(format!("http://{addr}"), Duration::from_millis(150));
        let mut resp = api.open_from(&format!("http://{addr}/track.flac"), 0).unwrap();
        let mut body = Vec::new();
        resp.read_to_end(&mut body).unwrap();
        assert_eq!(body, b"abcdef");
        h.join().unwrap();
    }

    #[test]
    fn open_from_times_out_when_stream_stalls() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = server.local_addr().unwrap();
        let h = std::thread::spawn(move || {
            let (mut sock, _) = server.accept().unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 256];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = sock.read(&mut buf).unwrap();
                if n == 0 { break; }
                request.extend_from_slice(&buf[..n]);
            }
            sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\n").unwrap();
            sock.write_all(b"a").unwrap();
            sock.flush().unwrap();
            std::thread::sleep(Duration::from_millis(500));
            let _ = sock.write_all(b"bcdef");
        });
        let api = Api::local_server_with_stream_timeout(format!("http://{addr}"), Duration::from_millis(150));
        let mut resp = api.open_from(&format!("http://{addr}/track.flac"), 0).unwrap();
        let mut first = [0u8; 1];
        resp.read_exact(&mut first).unwrap();
        assert_eq!(&first, b"a");
        let mut rest = [0u8; 5];
        let started = std::time::Instant::now();
        assert!(resp.read(&mut rest).is_err());
        assert!(started.elapsed() < Duration::from_millis(450));
        h.join().unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn download_client_binds_metadata_and_audio_without_changing_normal_route() {
        use std::io::{BufRead, Write};
        use std::net::{IpAddr, Ipv4Addr, TcpListener};
        let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let base = format!("http://{}", server.local_addr().unwrap());
        let target = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));
        let handle = std::thread::spawn(move || {
            let mut observed = Vec::new();
            for _ in 0..3 {
                let (mut socket, peer) = server.accept().unwrap();
                observed.push(peer.ip());
                let reader = std::io::BufReader::new(&socket);
                for line in reader.lines() {
                    if line.unwrap().is_empty() { break; }
                }
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nfile").unwrap();
            }
            observed
        });
        let api = Api::local_server(base.clone());
        let bound = api.on_wifi(target).unwrap();
        let path = std::env::temp_dir().join(format!("music-route-test-{}", std::process::id()));
        assert_eq!(bound.fetch_bytes(&base).unwrap(), b"file");
        bound.download_to(&base, &path, &std::sync::atomic::AtomicBool::new(false)).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"file");
        std::fs::remove_file(path).unwrap();
        assert_eq!(api.fetch_bytes(&base).unwrap(), b"file");
        assert_eq!(handle.join().unwrap(), [target, target, IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    }
}
