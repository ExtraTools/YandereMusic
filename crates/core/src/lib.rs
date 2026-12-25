//! Общее ядро YandereMusic: клиент API, звук, плеер, кэш и настройки без UI.

pub mod api;
pub mod audio;
pub mod config;
pub mod data;
#[cfg(any(target_os = "android", test))]
pub mod diagnostics;
#[cfg(not(any(target_os = "android", test)))]
pub mod diagnostics {
    pub fn event(_: &'static str, _: &'static str) {}
}
pub mod fmt;
pub mod player;
pub mod update;

/// У APK нет Java-обвязки платформенного верификатора reqwest 0.13.
/// На Android используем тот же набор доверенных корней Mozilla, что и для WebSocket.
pub fn http_builder() -> reqwest::blocking::ClientBuilder {
    let builder = reqwest::blocking::Client::builder();
    #[cfg(target_os = "android")]
    let builder = {
        static TLS: std::sync::OnceLock<rustls::ClientConfig> = std::sync::OnceLock::new();
        let tls = TLS.get_or_init(|| {
            let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            rustls::ClientConfig::builder_with_provider(rustls::crypto::aws_lc_rs::default_provider().into())
                .with_safe_default_protocol_versions()
                .expect("aws-lc-rs поддерживает TLS 1.2 и 1.3")
                .with_root_certificates(roots)
                .with_no_client_auth()
        });
        builder.tls_backend_preconfigured(tls.clone())
    };
    builder
}
