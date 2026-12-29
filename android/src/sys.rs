//! То, что на Android даёт система: папки приложения, модель телефона, браузер и путь
//! к установленным приложениям. Всё, кроме папок, идёт через JNI.

use jni::objects::{JClass, JObject, JString};
use jni::refs::Global;
use jni::{jni_sig, jni_str, Env, JValue};
use slint::android::AndroidApp;
use std::path::PathBuf;
use std::sync::OnceLock;

// Контекст процесса нужен плееру и очереди между двумя экземплярами Activity.
// Сильная ссылка на окно живёт только на потоке его android_main.
struct Process {
    vm: jni::JavaVM,
    context: Global<JObject<'static>>,
    files: PathBuf,
}
static PROCESS: OnceLock<Process> = OnceLock::new();
thread_local! {
    static ACTIVITY: std::cell::OnceCell<Global<JObject<'static>>> = const { std::cell::OnceCell::new() };
}

pub fn init(app: &AndroidApp) -> Option<()> {
    // SAFETY: AndroidApp владеет ссылкой на Activity до конца этого вызова.
    // Для последующей работы создаём собственные GlobalRef.
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    let (activity, context) = vm.attach_current_thread(|env| -> jni::errors::Result<_> {
        // SAFETY: Ссылка AndroidApp действительна в этой локальной рамке.
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr().cast()) };
        let ctx = env.call_method(&activity, jni_str!("getApplicationContext"), jni_sig!("()Landroid/content/Context;"), &[])?.l()?;
        Ok((env.new_global_ref(&activity)?, env.new_global_ref(ctx)?))
    }).ok()?;
    let files = app.internal_data_path()?;
    PROCESS.get_or_init(|| Process { vm, context, files });
    ACTIVITY.with(|a| a.set(activity).ok())
}

fn files_dir() -> PathBuf {
    PROCESS.get().expect("контекст Android инициализирован").files.clone()
}

/// Папка настроек: личная папка приложения, другим приложениям её не прочесть.
pub fn config_base() -> PathBuf {
    files_dir()
}

/// `files` и `cache` лежат рядом в папке приложения; cache система чистит сама, когда мало места.
pub fn cache_base() -> PathBuf {
    let files = files_dir();
    files.parent().map(|p| p.join("cache")).unwrap_or(files)
}

/// Для локального отчёта о совместимости.
pub fn api_level() -> i32 {
    with_env(|env, _| {
        env.get_static_field(jni_str!("android/os/Build$VERSION"), jni_str!("SDK_INT"), jni_sig!("I"))?.i()
    }).unwrap_or(0)
}

/// Android уже решил заменить окно, например после смены системных ресурсов.
pub fn changing_configuration() -> bool {
    with_env(|env, activity| {
        env.call_method(activity, jni_str!("isChangingConfigurations"), jni_sig!("()Z"), &[])?.z()
    }).unwrap_or(false)
}

/// Частота, на которой микширует выход телефона (`PROPERTY_OUTPUT_SAMPLE_RATE`).
/// На большинстве аппаратов это 48 кГц, не 44,1.
pub fn output_sample_rate() -> Option<u32> {
    let text = with_env(|env, activity| {
        let service = env.new_string("audio")?;
        let manager = env
            .call_method(activity, jni_str!("getSystemService"), jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"), &[JValue::Object(&service)])?
            .l()?;
        let key = env.new_string("android.media.property.OUTPUT_SAMPLE_RATE")?;
        let value = env
            .call_method(&manager, jni_str!("getProperty"), jni_sig!("(Ljava/lang/String;)Ljava/lang/String;"), &[JValue::Object(&key)])?
            .l()?;
        if value.as_raw().is_null() {
            return Ok(String::new());
        }
        java_string(env, value)
    })?;
    let rate = text.trim().parse::<u32>().ok()?;
    (8_000..=384_000).contains(&rate).then_some(rate)
}

/// Модель телефона: Яндекс показывает её в списке устройств аккаунта.
pub fn hostname() -> Option<String> {
    with_env(|env, _| {
        let model = env.get_static_field(jni_str!("android/os/Build"), jni_str!("MODEL"), jni_sig!("Ljava/lang/String;"))?.l()?;
        java_string(env, model)
    })
}

/// Открыть адрес в браузере.
pub fn open_url(url: &str) {
    let Some(url) = yamusic_core::api::client::browser_url(url) else { return };
    let ok = with_env(|env, activity| {
        let text = env.new_string(&url)?;
        let uri = env
            .call_static_method(jni_str!("android/net/Uri"), jni_str!("parse"), jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"), &[JValue::Object(&text)])?
            .l()?;
        let action = env.new_string("android.intent.action.VIEW")?;
        let intent = env.new_object(
            jni_str!("android/content/Intent"),
            jni_sig!("(Ljava/lang/String;Landroid/net/Uri;)V"),
            &[JValue::Object(&action), JValue::Object(&uri)],
        )?;
        const FLAG_ACTIVITY_NEW_TASK: i32 = 0x1000_0000;
        env.call_method(&intent, jni_str!("addFlags"), jni_sig!("(I)Landroid/content/Intent;"), &[JValue::Int(FLAG_ACTIVITY_NEW_TASK)])?;
        env.call_method(activity, jni_str!("startActivity"), jni_sig!("(Landroid/content/Intent;)V"), &[JValue::Object(&intent)])?;
        Ok(())
    });
    if ok.is_none() {
        yamusic_core::config::log("не удалось открыть ссылку");
    }
}

/// Отдать ссылку системному «Поделиться».
pub fn share(text: &str) {
    let ok = with_env(|env, activity| {
        let action = env.new_string("android.intent.action.SEND")?;
        let intent = env.new_object(jni_str!("android/content/Intent"), jni_sig!("(Ljava/lang/String;)V"), &[JValue::Object(&action)])?;
        let mime = env.new_string("text/plain")?;
        env.call_method(&intent, jni_str!("setType"), jni_sig!("(Ljava/lang/String;)Landroid/content/Intent;"), &[JValue::Object(&mime)])?;
        let key = env.new_string("android.intent.extra.TEXT")?;
        let value = env.new_string(text)?;
        env.call_method(
            &intent,
            jni_str!("putExtra"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;"),
            &[JValue::Object(&key), JValue::Object(&value)],
        )?;
        let chooser = env
            .call_static_method(
                jni_str!("android/content/Intent"),
                jni_str!("createChooser"),
                jni_sig!("(Landroid/content/Intent;Ljava/lang/CharSequence;)Landroid/content/Intent;"),
                &[JValue::Object(&intent), JValue::Object(&JObject::null())],
            )?
            .l()?;
        env.call_method(activity, jni_str!("startActivity"), jni_sig!("(Landroid/content/Intent;)V"), &[JValue::Object(&chooser)])?;
        Ok(())
    });
    if ok.is_none() {
        yamusic_core::config::log("не удалось открыть «Поделиться»");
    }
}

/// Путь к APK установленного приложения. Без `<queries>` в манифесте Android 11+ его не покажет.
pub fn package_path(package: &str) -> Option<PathBuf> {
    with_env(|env, activity| {
        let pm = env.call_method(activity, jni_str!("getPackageManager"), jni_sig!("()Landroid/content/pm/PackageManager;"), &[])?.l()?;
        let name = env.new_string(package)?;
        let info = env
            .call_method(
                &pm,
                jni_str!("getApplicationInfo"),
                jni_sig!("(Ljava/lang/String;I)Landroid/content/pm/ApplicationInfo;"),
                &[JValue::Object(&name), JValue::Int(0)],
            )?
            .l()?;
        let dir = env.get_field(&info, jni_str!("sourceDir"), jni_sig!("Ljava/lang/String;"))?.l()?;
        java_string(env, dir)
    })
    .map(PathBuf::from)
}

/// Общая папка «Музыка» во внешней памяти.
pub fn music_dir() -> Option<PathBuf> {
    with_env(|env, _| {
        let kind = env.get_static_field(jni_str!("android/os/Environment"), jni_str!("DIRECTORY_MUSIC"), jni_sig!("Ljava/lang/String;"))?.l()?;
        let dir = env
            .call_static_method(
                jni_str!("android/os/Environment"),
                jni_str!("getExternalStoragePublicDirectory"),
                jni_sig!("(Ljava/lang/String;)Ljava/io/File;"),
                &[JValue::Object(&kind)],
            )?
            .l()?;
        let path = env.call_method(&dir, jni_str!("getAbsolutePath"), jni_sig!("()Ljava/lang/String;"), &[])?.l()?;
        java_string(env, path)
    })
    .map(PathBuf::from)
}

/// Готовые файлы в папке качества, включая подкаталоги для одноимённых треков.
pub fn saved_audio(folder: &str) -> Result<String, ()> {
    with_env(|env, context| {
        let sdk = env.get_static_field(jni_str!("android/os/Build$VERSION"), jni_str!("SDK_INT"), jni_sig!("I"))?.i()?;
        if sdk < 29 { return Ok(String::new()); }
        let class = app_class(env, context, "app.local.yamusicrs.likes.MusicStore")?;
        let folder = env.new_string(folder)?;
        let names = env.call_static_method(
            class, jni_str!("existing"), jni_sig!("(Landroid/content/Context;Ljava/lang/String;)Ljava/lang/String;"),
            &[context.into(), (&folder).into()],
        )?.l()?;
        java_string(env, names)
    }).ok_or(())
}

pub fn download_update(
    asset: &yamusic_core::update::AndroidAsset, patch: bool,
    release: &yamusic_core::update::AndroidRelease, automatic: bool,
) -> bool {
    with_env(|env, activity| {
        let url = env.new_string(&asset.url)?;
        let hash = env.new_string(&asset.sha256)?;
        let apk = env.new_string(&release.apk.sha256)?;
        let started = env.call_method(activity, jni_str!("downloadUpdate"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;JZILjava/lang/String;Z)Z"),
            &[(&url).into(), (&hash).into(), JValue::Long(asset.bytes as i64), JValue::Bool(patch),
              JValue::Int(release.build as i32), (&apk).into(), JValue::Bool(automatic)])?;
        started.z()
    }).unwrap_or(false)
}

pub fn restore_update() -> bool {
    with_env(|env, activity| {
        env.call_method(activity, jni_str!("restoreUpdate"), jni_sig!("()V"), &[])?;
        Ok(())
    }).is_some()
}

pub fn alpha_action(action: i32) {
    with_env(|env, activity| {
        env.call_method(activity, jni_str!("alphaAction"), jni_sig!("(I)V"), &[JValue::Int(action)])?;
        Ok(())
    });
}

pub fn install_ready() {
    with_env(|env, activity| {
        env.call_method(activity, jni_str!("installReady"), jni_sig!("()V"), &[])?;
        Ok(())
    });
}

pub fn cancel_update() {
    with_env(|env, activity| {
        env.call_method(activity, jni_str!("cancelUpdate"), jni_sig!("()V"), &[])?;
        Ok(())
    });
}

pub fn pick_update(patch: bool) {
    with_env(|env, activity| {
        env.call_method(activity, jni_str!("pickUpdate"), jni_sig!("(Z)V"), &[JValue::Bool(patch)])?;
        Ok(())
    });
}

/// На потоке Slint только просим Activity показать системный выбор документа.
pub fn export_log() {
    if with_env(|env, activity| {
        env.call_method(activity, jni_str!("exportLog"), jni_sig!("()V"), &[])?;
        Ok(())
    }).is_none() {
        yamusic_core::config::log("не удалось открыть окно экспорта журнала");
    }
}

/// Вызывается рабочим потоком Activity только после подтверждения места сохранения.
#[no_mangle]
pub extern "system" fn Java_app_local_yamusicrs_likes_MusicActivity_exportLogTo<'a>(
    _: jni::EnvUnowned<'a>, _: JClass<'a>, fd: i32,
) -> jni::sys::jboolean {
    use std::os::fd::BorrowedFd;
    use yamusic_core::diagnostics as diag;
    if fd < 0 { return jni::sys::JNI_FALSE; }
    // Activity держит ParcelFileDescriptor открытым до возврата из вызова.
    // Дубликат принадлежит Rust. Поддерживаем также каналы без seek.
    let output = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned();
    match output.and_then(|out| diag::export_to(std::fs::File::from(out))) {
        Ok(bytes) => {
            diag::detail("Журнал", "Сохранён в TXT", &[("Байт", bytes)]);
            jni::sys::JNI_TRUE
        }
        Err(_) => {
            diag::error("Журнал", "Сбой экспорта в TXT", &[]);
            jni::sys::JNI_FALSE
        }
    }
}

pub fn find_music() {
    with_env(|env, activity| {
        env.call_method(activity, jni_str!("findMusic"), jni_sig!("()V"), &[])?;
        Ok(())
    });
}

pub fn open_audio(path: &std::path::Path) -> Option<std::fs::File> {
    use std::os::fd::FromRawFd;
    let folder = path.parent()?.to_str()?;
    let name = path.file_name()?.to_str()?;
    let fd = with_env(|env, context| {
        let class = app_class(env, context, "app.local.yamusicrs.likes.MusicStore")?;
        let folder = env.new_string(folder)?;
        let name = env.new_string(name)?;
        env.call_static_method(class, jni_str!("openSaved"),
            jni_sig!("(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;)I"),
            &[context.into(), (&folder).into(), (&name).into()])?.i()
    })?;
    // SAFETY: openSaved передал владение через detachFd.
    (fd >= 0).then(|| unsafe { std::fs::File::from_raw_fd(fd) })
}

/// На API 29+ MediaStore отдаёт дескриптор новой скрытой записи. После успешной
/// записи и синхронизации публикуем её. На API 26–28 вызывающий использует обычный файл.
pub fn publish_audio(
    folder: &str,
    name: &str,
    write: impl FnOnce(std::fs::File) -> Result<(), String>,
) -> Result<bool, String> {
    use std::os::fd::FromRawFd;
    with_env(|env, context| {
        let sdk = env.get_static_field(jni_str!("android/os/Build$VERSION"), jni_str!("SDK_INT"), jni_sig!("I"))?.i()?;
        if sdk < 29 { return Ok(Ok(false)); }
        let class = app_class(env, context, "app.local.yamusicrs.likes.MusicStore")?;
        let folder = env.new_string(folder)?;
        let name = env.new_string(name)?;
        let row = env.call_static_method(
            class, jni_str!("create"),
            jni_sig!("(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;)Lapp/local/yamusicrs/likes/MusicStore;"),
            &[context.into(), (&folder).into(), (&name).into()],
        )?.l()?;
        let fd = env.call_method(&row, jni_str!("open"), jni_sig!("()I"), &[])?.i()?;
        if fd < 0 {
            env.call_method(&row, jni_str!("abort"), jni_sig!("()V"), &[])?;
            return Ok(Err("MediaStore не открыл файл".into()));
        }
        // SAFETY: MusicStore.open передаёт в Rust владение новым дескриптором посредством detachFd.
        let result = write(unsafe { std::fs::File::from_raw_fd(fd) });
        if let Err(e) = result {
            env.call_method(&row, jni_str!("abort"), jni_sig!("()V"), &[])?;
            return Ok(Err(e));
        }
        if !env.call_method(&row, jni_str!("commit"), jni_sig!("()Z"), &[])?.z()? {
            return Ok(Err("MediaStore не подтвердил запись".into()));
        }
        Ok(Ok(true))
    }).unwrap_or_else(|| Err("Не удалось создать файл в медиатеке".into()))
}

/// Показать файл в медиатеке, чтобы его сразу видели другие плееры.
pub fn scan_file(path: &std::path::Path) {
    with_env(|env, activity| {
        let path = env.new_string(path.to_string_lossy())?;
        let paths = env.new_object_array(1, jni_str!("java/lang/String"), &path)?;
        let null = JObject::null();
        env.call_static_method(
            jni_str!("android/media/MediaScannerConnection"),
            jni_str!("scanFile"),
            jni_sig!("(Landroid/content/Context;[Ljava/lang/String;[Ljava/lang/String;Landroid/media/MediaScannerConnection$OnScanCompletedListener;)V"),
            &[JValue::Object(activity), JValue::Object(&paths), JValue::Object(&null), JValue::Object(&null)],
        )?;
        Ok(())
    });
}

/// Можно ли писать в «Музыку». До Android 10 на это нужно разрешение: спросим его.
pub fn storage_permission() -> bool {
    with_env(|env, activity| {
        let sdk = env.get_static_field(jni_str!("android/os/Build$VERSION"), jni_str!("SDK_INT"), jni_sig!("I"))?.i()?;
        if sdk >= 29 {
            return Ok(true);
        }
        let perm = env.new_string("android.permission.WRITE_EXTERNAL_STORAGE")?;
        let granted = env.call_method(activity, jni_str!("checkSelfPermission"), jni_sig!("(Ljava/lang/String;)I"), &[JValue::Object(&perm)])?.i()? == 0;
        // Во время автоматической загрузки окно может быть закрыто.
        if !granted && ACTIVITY.with(|a| a.get().is_some()) {
            let perms = env.new_object_array(1, jni_str!("java/lang/String"), &perm)?;
            env.call_method(activity, jni_str!("requestPermissions"), jni_sig!("([Ljava/lang/String;I)V"), &[JValue::Object(&perms), JValue::Int(1)])?;
        }
        Ok(granted)
    })
    .unwrap_or(false)
}

/// Включена ли тёмная тема системы.
pub fn night_mode() -> bool {
    with_env(|env, activity| {
        let res = env.call_method(activity, jni_str!("getResources"), jni_sig!("()Landroid/content/res/Resources;"), &[])?.l()?;
        let conf = env.call_method(&res, jni_str!("getConfiguration"), jni_sig!("()Landroid/content/res/Configuration;"), &[])?.l()?;
        // UI_MODE_NIGHT_MASK и UI_MODE_NIGHT_YES.
        Ok(env.get_field(&conf, jni_str!("uiMode"), jni_sig!("I"))?.i()? & 0x30 == 0x20)
    })
    .unwrap_or(false)
}

/// Тёмные значки статус-бара и навигации над светлым экраном (#254).
pub fn set_light_bars(status: bool, navigation: bool) {
    with_env(|env, activity| {
        let class = app_class(env, activity, "app.local.yamusicrs.likes.SystemBars")?;
        env.call_static_method(
            class,
            jni_str!("setLight"),
            jni_sig!("(Landroid/app/Activity;ZZ)V"),
            &[JValue::Object(activity), JValue::Bool(status), JValue::Bool(navigation)],
        )?;
        Ok(())
    });
}

/// Android 8+. Учитывает системный запрет анимаций и экономию батареи.
pub fn animations_enabled() -> bool {
    with_env(|env, _| {
        env.call_static_method(
            jni_str!("android/animation/ValueAnimator"),
            jni_str!("areAnimatorsEnabled"),
            jni_sig!("()Z"),
            &[],
        )?.z()
    }).unwrap_or(true)
}

/// Масштаб текста Android отличается от плотности дисплея.
pub fn font_scale() -> f32 {
    with_env(|env, activity| {
        let res = env.call_method(activity, jni_str!("getResources"), jni_sig!("()Landroid/content/res/Resources;"), &[])?.l()?;
        let cfg = env.call_method(&res, jni_str!("getConfiguration"), jni_sig!("()Landroid/content/res/Configuration;"), &[])?.l()?;
        env.get_field(&cfg, jni_str!("fontScale"), jni_sig!("F"))?.f()
    }).filter(|s| s.is_finite() && *s > 0.0).unwrap_or(1.0)
}

/// Высота статус-бара в dp.
pub fn status_bar_height() -> Option<f32> {
    with_env(|env, activity| {
        let res = env.call_method(activity, jni_str!("getResources"), jni_sig!("()Landroid/content/res/Resources;"), &[])?.l()?;
        let name = env.new_string("status_bar_height")?;
        let kind = env.new_string("dimen")?;
        let package = env.new_string("android")?;
        let id = env
            .call_method(&res, jni_str!("getIdentifier"), jni_sig!("(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)I"), &[(&name).into(), (&kind).into(), (&package).into()])?
            .i()?;
        let px = env.call_method(&res, jni_str!("getDimensionPixelSize"), jni_sig!("(I)I"), &[id.into()])?.i()?;
        let metrics = env.call_method(&res, jni_str!("getDisplayMetrics"), jni_sig!("()Landroid/util/DisplayMetrics;"), &[])?.l()?;
        let density = env.get_field(&metrics, jni_str!("density"), jni_sig!("F"))?.f()?;
        Ok(px as f32 / density)
    })
}

fn java_string(env: &mut Env, obj: JObject) -> jni::errors::Result<String> {
    env.cast_local::<JString>(obj)?.try_to_string(env)
}

/// Вызов Java из любого потока. Исключение Java гасится и превращается в None.
#[track_caller]
pub(crate) fn with_env<T>(f: impl FnOnce(&mut Env, &JObject) -> jni::errors::Result<T>) -> Option<T> {
    let app = PROCESS.get()?;
    let result = app.vm.attach_current_thread(|env| {
        let result = ACTIVITY.with(|a| f(env, a.get().unwrap_or(&app.context).as_obj()));
        if env.exception_check() {
            env.exception_clear();
            return Err(jni::errors::Error::JavaException);
        }
        result
    });
    if result.is_err() {
        let at = std::panic::Location::caller();
        yamusic_core::diagnostics::error("JNI", "Сбой системного вызова",
            &[("Строка", at.line().into()), ("Столбец", at.column().into())]);
    }
    result.ok()
}

/// На нативных потоках FindClass по умолчанию видит только системные классы.
pub fn app_class<'a>(env: &mut Env<'a>, context: &JObject, name: &str) -> jni::errors::Result<JClass<'a>> {
    let loader = env.call_method(context, jni_str!("getClassLoader"), jni_sig!("()Ljava/lang/ClassLoader;"), &[])?.l()?;
    let name = env.new_string(name)?;
    let class = env.call_method(loader, jni_str!("loadClass"), jni_sig!("(Ljava/lang/String;)Ljava/lang/Class;"), &[(&name).into()])?.l()?;
    env.cast_local::<JClass>(class)
}

pub fn maximum_frame_rate() -> u16 {
    let hz = with_env(|env, activity| {
        env.call_method(activity, jni_str!("maximumFrameRate"), jni_sig!("()I"), &[])?.i()
    }).unwrap_or(0);
    yamusic_core::config::display::ceiling(hz.max(0) as u32)
}

pub fn first_frame() {
    with_env(|env, activity| {
        env.call_method(activity, jni_str!("firstFrame"), jni_sig!("()V"), &[])?;
        Ok(())
    });
}

pub fn configure_release_notifications(enabled: bool) {
    with_env(|env, activity| {
        env.call_method(activity, jni_str!("configureReleaseNotifications"), jni_sig!("(Z)V"), &[JValue::Bool(enabled)])?;
        Ok(())
    });
}

pub fn notify_release(version: &str, build: u32) {
    let Ok(build) = i32::try_from(build) else { return };
    with_env(|env, activity| {
        let version = env.new_string(version)?;
        env.call_method(
            activity, jni_str!("notifyRelease"), jni_sig!("(Ljava/lang/String;I)V"),
            &[JValue::Object(&version), JValue::Int(build)],
        )?;
        Ok(())
    });
}

pub fn release_notifications_allowed() -> bool {
    with_env(|env, activity| {
        env.call_method(activity, jni_str!("releaseNotificationsAllowed"), jni_sig!("()Z"), &[])?.z()
    }).unwrap_or(false)
}

pub fn can_request_notifications() -> bool {
    with_env(|env, activity| {
        env.call_method(activity, jni_str!("canRequestNotifications"), jni_sig!("()Z"), &[])?.z()
    }).unwrap_or(false)
}

/// Только после явного выбора скачивания или включения уведомлений о выпусках.
/// На Android 13+ отказ не мешает передаче, но скрывает уведомление в шторке.
pub fn request_download_notifications() {
    if ACTIVITY.with(|a| a.get().is_none()) { return; }
    with_env(|env, activity| {
        env.call_method(activity, jni_str!("requestDownloadNotifications"), jni_sig!("()V"), &[])?;
        Ok(())
    });
}

/// Никаких имён файлов, треков, URL и данных аккаунта в уведомлении.
pub fn download_notice(id: u64, revision: u64, p: &crate::download::Progress) {
    let result = with_env(|env, context| {
        let class = app_class(env, context, "app.local.yamusicrs.likes.DownloadService")?;
        use crate::download::Wait;
        let state = if !p.active { 0 } else if p.paused { 2 } else {
            match p.waiting { Wait::None => 1, Wait::Network => 3, Wait::Wifi => 4 }
        };
        env.call_static_method(
            class, jni_str!("update"), jni_sig!("(Landroid/content/Context;JJIIII)V"),
            &[JValue::Object(context), JValue::Long(id as i64), JValue::Long(revision as i64),
                JValue::Int(state), JValue::Int(p.done as i32), JValue::Int(p.total as i32), JValue::Int(p.errors as i32)],
        )?;
        Ok(())
    });
    if result.is_none() {
        yamusic_core::diagnostics::error("Загрузки", "Ошибка связи с уведомлением", &[]);
    }
}

/// Подписываемся только на время активной партии. Подписка не зависит от окна.
pub fn monitor_download(id: u64, enable: bool) -> bool {
    with_env(|env, context| {
        let class = app_class(env, context, "app.local.yamusicrs.likes.DownloadNetwork")?;
        env.call_static_method(
            class, jni_str!("watch"), jni_sig!("(Landroid/content/Context;JZ)Z"),
            &[JValue::Object(context), JValue::Long(id as i64), enable.into()],
        )?.z()
    }).unwrap_or(false)
}
