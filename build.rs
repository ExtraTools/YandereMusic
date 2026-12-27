/// Имя приложения для людей: заголовок окна, трей, диспетчер задач, Discord, список устройств
/// в аккаунте Яндекса. В коде доступно как `env!("APP_NAME")`.
const APP_NAME: &str = "Яндекс Музыка RS";

fn main() {
    println!("cargo:rustc-env=APP_NAME={APP_NAME}");
    // В интерфейсе опускаем нулевой патч. Обновлятор сверяет полную версию.
    let version = env!("CARGO_PKG_VERSION");
    let display = version.strip_suffix(".0").filter(|s| s.matches('.').count() == 1).unwrap_or(version);
    println!("cargo:rustc-env=APP_VERSION={display}");
    slint_build::compile_with_config(
        "ui/app.slint",
        slint_build::CompilerConfiguration::new()
            .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles)
            .with_style("fluent".into()),
    )
    .unwrap();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        resources::embed(version, display);
    }
}

/// На Windows используем rc.exe из SDK, при кросс-сборке — llvm-rc.
mod resources {
    use super::APP_NAME;
    use std::path::{Path, PathBuf};

    pub fn embed(version: &str, display: &str) {
        let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        println!("cargo:rerun-if-changed=icons/app.ico");
        println!("cargo:rerun-if-changed=packaging/windows/app.manifest");
        println!("cargo:rerun-if-env-changed=RC");
        std::fs::copy("icons/app.ico", out.join("app.ico")).expect("icons/app.ico");
        let nums: Vec<&str> = version.split(['.', '-', '+']).take(3).collect();
        let numeric = format!("{}.0", nums.join("."));
        let manifest = include_str!("packaging/windows/app.manifest").replace("@VERSION@", &numeric);
        std::fs::write(out.join("app.manifest"), manifest).expect("app.manifest");
        let script = format!(r#"#pragma code_page(65001)
1 ICON "app.ico"
1 24 "app.manifest"
{}"#, version_info(version, display, &numeric.replace('.', ",")));
        std::fs::write(out.join("app.rc"), script).unwrap();
        let rc = std::env::var_os("RC").map(PathBuf::from)
            .or_else(find_rc).unwrap_or_else(|| if cfg!(windows) { "rc.exe".into() } else { "llvm-rc".into() });
        let mut cmd = std::process::Command::new(&rc);
        if rc.file_stem().is_some_and(|s| s.to_string_lossy().starts_with("llvm-rc")) {
            cmd.args(["/no-preprocess", "/C", "65001"]);
        } else {
            cmd.arg("/nologo");
        }
        let status = cmd.current_dir(&out).args(["/fo", "app.res", "app.rc"])
            .status().expect("Для сборки Windows нужен rc.exe или llvm-rc");
        assert!(status.success(), "Не удалось встроить значок и манифест приложения");
        println!("cargo:rustc-link-arg-bins={}", out.join("app.res").display());
        println!("cargo:rustc-link-arg-bins=/MANIFEST:NO");
    }

    fn version_info(version: &str, display: &str, num: &str) -> String {
        let exe = std::env::var("CARGO_PKG_NAME").unwrap();
        format!(
            r#"1 VERSIONINFO
FILEVERSION {num}
PRODUCTVERSION {num}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "041904B0"
    BEGIN
      VALUE "FileDescription", "{APP_NAME}"
      VALUE "ProductName", "{APP_NAME}"
      VALUE "FileVersion", "{version}"
      VALUE "ProductVersion", "{display}"
      VALUE "InternalName", "{exe}"
      VALUE "OriginalFilename", "{exe}.exe"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x419, 1200
  END
END
"#
        )
    }

    fn find_rc() -> Option<PathBuf> {
        let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
        let mut vers: Vec<PathBuf> = std::fs::read_dir(kits).ok()?.filter_map(|e| e.ok().map(|e| e.path())).collect();
        vers.sort();
        vers.into_iter().rev().map(|v| v.join("x64").join("rc.exe")).find(|p| p.exists())
    }
}
