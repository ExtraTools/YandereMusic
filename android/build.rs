fn main() {
    println!("cargo:rerun-if-changed=AndroidManifest.xml");
    println!("cargo:rerun-if-changed=ui");
    println!("cargo:rerun-if-changed=../shared/ui");
    let manifest = std::fs::read_to_string("AndroidManifest.xml").expect("нет манифеста");
    let attr = |name| {
        let marker = format!("android:{name}=\"");
        manifest.split_once(&marker).and_then(|(_, tail)| tail.split_once('"')).map(|(value, _)| value)
            .unwrap_or_else(|| panic!("нет атрибута android:{name}"))
    };
    // У обычного выпуска в Android два числа, у патча и в Cargo — три.
    let version = attr("versionName");
    let cargo_version = match version.split('.').count() {
        2 => format!("{version}.0"),
        3 => version.to_owned(),
        _ => panic!("нужна версия X.Y или X.Y.Z"),
    };
    assert_eq!(cargo_version, env!("CARGO_PKG_VERSION"), "версии Cargo и Android должны совпадать");
    println!("cargo:rustc-env=ANDROID_VERSION_NAME={version}");
    let code: u32 = attr("versionCode").parse().expect("неверный versionCode");
    assert!((2..=2_100_000_000).contains(&code), "неверный номер сборки после 1.0");
    println!("cargo:rustc-env=ANDROID_VERSION_CODE={code}");
    println!("cargo:rustc-env=APP_NAME={}", attr("label"));
    // Ресурсы Slint должны открываться и на устройстве без исходной папки ui.
    let config = slint_build::CompilerConfiguration::new()
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles);
    slint_build::compile_with_config("ui/app.slint", config).unwrap();
}
