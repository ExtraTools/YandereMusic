//! То, что на Android даёт система: папки приложения, модель телефона, браузер и путь
//! к установленным приложениям. Всё, кроме папок, идёт через JNI.

use jni::objects::{GlobalRef, JClass, JObject, JString, JValue};
use jni::JNIEnv;
use slint::android::AndroidApp;
use std::path::PathBuf;
use std::sync::OnceLock;

// Контекст процесса нужен плееру и очереди между двумя экземплярами Activity.
// Сильная ссылка на окно живёт только на потоке его android_main.
struct Process {
    vm: jni::JavaVM,
    context: GlobalRef,
    files: PathBuf,
}
static PROCESS: OnceLock<Process> = OnceLock::new();
thread_local! {
    static ACTIVITY: std::cell::OnceCell<GlobalRef> = const { std::cell::OnceCell::new() };
}

pub fn init(app: &AndroidApp) -> Option<()> {
    // SAFETY: AndroidApp владеет ссылкой на Activity до конца этого вызова.
    // Для последующей работы создаём собственные GlobalRef.
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) }.ok()?;
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
    let (activity, context) = {
        let mut env = vm.attach_current_thread().ok()?;
        let ctx = env.call_method(&activity, "getApplicationContext", "()Landroid/content/Context;", &[]).ok()?.l().ok()?;
        (env.new_global_ref(&activity).ok()?, env.new_global_ref(ctx).ok()?)
    };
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

/// Частота, на которой микширует выход телефона (`PROPERTY_OUTPUT_SAMPLE_RATE`).
/// На большинстве аппаратов это 48 кГц, не 44,1.
pub fn output_sample_rate() -> Option<u32> {
    let text = with_env(|env, activity| {
        let service = env.new_string("audio")?;
        let manager = env
            .call_method(activity, "getSystemService", "(Ljava/lang/String;)Ljava/lang/Object;", &[JValue::Object(&service)])?
            .l()?;
        let key = env.new_string("android.media.property.OUTPUT_SAMPLE_RATE")?;
        let value = env
            .call_method(&manager, "getProperty", "(Ljava/lang/String;)Ljava/lang/String;", &[JValue::Object(&key)])?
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
        let model = env.get_static_field("android/os/Build", "MODEL", "Ljava/lang/String;")?.l()?;
        java_string(env, model)
    })
}

/// Открыть адрес в браузере.
pub fn open_url(url: &str) {
    let Some(url) = yamusic_core::api::client::browser_url(url) else { return };
    let ok = with_env(|env, activity| {
        let text = env.new_string(&url)?;
        let uri = env
            .call_static_method("android/net/Uri", "parse", "(Ljava/lang/String;)Landroid/net/Uri;", &[JValue::Object(&text)])?
            .l()?;
        let action = env.new_string("android.intent.action.VIEW")?;
        let intent = env.new_object(
            "android/content/Intent",
            "(Ljava/lang/String;Landroid/net/Uri;)V",
            &[JValue::Object(&action), JValue::Object(&uri)],
        )?;
        const FLAG_ACTIVITY_NEW_TASK: i32 = 0x1000_0000;
        env.call_method(&intent, "addFlags", "(I)Landroid/content/Intent;", &[JValue::Int(FLAG_ACTIVITY_NEW_TASK)])?;
        env.call_method(activity, "startActivity", "(Landroid/content/Intent;)V", &[JValue::Object(&intent)])?;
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
        let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", &[JValue::Object(&action)])?;
        let mime = env.new_string("text/plain")?;
        env.call_method(&intent, "setType", "(Ljava/lang/String;)Landroid/content/Intent;", &[JValue::Object(&mime)])?;
        let key = env.new_string("android.intent.extra.TEXT")?;
        let value = env.new_string(text)?;
        env.call_method(
            &intent,
            "putExtra",
            "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;",
            &[JValue::Object(&key), JValue::Object(&value)],
        )?;
        let chooser = env
            .call_static_method(
                "android/content/Intent",
                "createChooser",
                "(Landroid/content/Intent;Ljava/lang/CharSequence;)Landroid/content/Intent;",
                &[JValue::Object(&intent), JValue::Object(&JObject::null())],
            )?
            .l()?;
        env.call_method(activity, "startActivity", "(Landroid/content/Intent;)V", &[JValue::Object(&chooser)])?;
        Ok(())
    });
    if ok.is_none() {
        yamusic_core::config::log("не удалось открыть «Поделиться»");
    }
}

/// Путь к APK установленного приложения. Без `<queries>` в манифесте Android 11+ его не покажет.
pub fn package_path(package: &str) -> Option<PathBuf> {
    with_env(|env, activity| {
        let pm = env.call_method(activity, "getPackageManager", "()Landroid/content/pm/PackageManager;", &[])?.l()?;
        let name = env.new_string(package)?;
        let info = env
            .call_method(
                &pm,
                "getApplicationInfo",
                "(Ljava/lang/String;I)Landroid/content/pm/ApplicationInfo;",
                &[JValue::Object(&name), JValue::Int(0)],
            )?
            .l()?;
        let dir = env.get_field(&info, "sourceDir", "Ljava/lang/String;")?.l()?;
        java_string(env, dir)
    })
    .map(PathBuf::from)
}

/// Общая папка «Музыка» во внешней памяти.
pub fn music_dir() -> Option<PathBuf> {
    with_env(|env, _| {
        let kind = env.get_static_field("android/os/Environment", "DIRECTORY_MUSIC", "Ljava/lang/String;")?.l()?;
        let dir = env
            .call_static_method(
                "android/os/Environment",
                "getExternalStoragePublicDirectory",
                "(Ljava/lang/String;)Ljava/io/File;",
                &[JValue::Object(&kind)],
            )?
            .l()?;
        let path = env.call_method(&dir, "getAbsolutePath", "()Ljava/lang/String;", &[])?.l()?;
        java_string(env, path)
    })
    .map(PathBuf::from)
}

/// Готовые файлы в папке качества, включая подкаталоги для одноимённых треков.
pub fn saved_audio(folder: &str) -> Option<String> {
    with_env(|env, context| {
        let sdk = env.get_static_field("android/os/Build$VERSION", "SDK_INT", "I")?.i()?;
        if sdk < 29 { return Ok(None); }
        let class = app_class(env, context, "app.local.yamusicrs.likes.MusicStore")?;
        let folder = env.new_string(folder)?;
        let names = env.call_static_method(
            class, "existing", "(Landroid/content/Context;Ljava/lang/String;)Ljava/lang/String;",
            &[context.into(), (&folder).into()],
        )?.l()?;
        java_string(env, names).map(Some)
    }).flatten()
}

pub fn pick_update(patch: bool) {
    with_env(|env, activity| {
        env.call_method(activity, "pickUpdate", "(Z)V", &[JValue::Bool(patch.into())])?;
        Ok(())
    });
}

pub fn find_music() {
    with_env(|env, activity| {
        env.call_method(activity, "findMusic", "()V", &[])?;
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
        env.call_static_method(class, "openSaved",
            "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;)I",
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
        let sdk = env.get_static_field("android/os/Build$VERSION", "SDK_INT", "I")?.i()?;
        if sdk < 29 { return Ok(Ok(false)); }
        let class = app_class(env, context, "app.local.yamusicrs.likes.MusicStore")?;
        let folder = env.new_string(folder)?;
        let name = env.new_string(name)?;
        let row = env.call_static_method(
            class, "create",
            "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;)Lapp/local/yamusicrs/likes/MusicStore;",
            &[context.into(), (&folder).into(), (&name).into()],
        )?.l()?;
        let fd = env.call_method(&row, "open", "()I", &[])?.i()?;
        if fd < 0 {
            env.call_method(&row, "abort", "()V", &[])?;
            return Ok(Err("MediaStore не открыл файл".into()));
        }
        // SAFETY: MusicStore.open передаёт в Rust владение новым дескриптором посредством detachFd.
        let result = write(unsafe { std::fs::File::from_raw_fd(fd) });
        if let Err(e) = result {
            env.call_method(&row, "abort", "()V", &[])?;
            return Ok(Err(e));
        }
        if !env.call_method(&row, "commit", "()Z", &[])?.z()? {
            return Ok(Err("MediaStore не подтвердил запись".into()));
        }
        Ok(Ok(true))
    }).unwrap_or_else(|| Err("Не удалось создать файл в медиатеке".into()))
}

/// Показать файл в медиатеке, чтобы его сразу видели другие плееры.
pub fn scan_file(path: &std::path::Path) {
    with_env(|env, activity| {
        let path = env.new_string(path.to_string_lossy())?;
        let paths = env.new_object_array(1, "java/lang/String", &path)?;
        let null = JObject::null();
        env.call_static_method(
            "android/media/MediaScannerConnection",
            "scanFile",
            "(Landroid/content/Context;[Ljava/lang/String;[Ljava/lang/String;Landroid/media/MediaScannerConnection$OnScanCompletedListener;)V",
            &[JValue::Object(activity), JValue::Object(&paths), JValue::Object(&null), JValue::Object(&null)],
        )?;
        Ok(())
    });
}

/// Можно ли писать в «Музыку». До Android 10 на это нужно разрешение: спросим его.
pub fn storage_permission() -> bool {
    with_env(|env, activity| {
        let sdk = env.get_static_field("android/os/Build$VERSION", "SDK_INT", "I")?.i()?;
        if sdk >= 29 {
            return Ok(true);
        }
        let perm = env.new_string("android.permission.WRITE_EXTERNAL_STORAGE")?;
        let granted = env.call_method(activity, "checkSelfPermission", "(Ljava/lang/String;)I", &[JValue::Object(&perm)])?.i()? == 0;
        // Во время автоматической загрузки окно может быть закрыто.
        if !granted && ACTIVITY.with(|a| a.get().is_some()) {
            let perms = env.new_object_array(1, "java/lang/String", &perm)?;
            env.call_method(activity, "requestPermissions", "([Ljava/lang/String;I)V", &[JValue::Object(&perms), JValue::Int(1)])?;
        }
        Ok(granted)
    })
    .unwrap_or(false)
}

/// Включена ли тёмная тема системы.
pub fn night_mode() -> bool {
    with_env(|env, activity| {
        let res = env.call_method(activity, "getResources", "()Landroid/content/res/Resources;", &[])?.l()?;
        let conf = env.call_method(&res, "getConfiguration", "()Landroid/content/res/Configuration;", &[])?.l()?;
        // UI_MODE_NIGHT_MASK и UI_MODE_NIGHT_YES.
        Ok(env.get_field(&conf, "uiMode", "I")?.i()? & 0x30 == 0x20)
    })
    .unwrap_or(false)
}

/// Тёмные значки статус-бара и навигации над светлым экраном (#254).
pub fn set_light_bars(light: bool) {
    with_env(|env, activity| {
        let class = app_class(env, activity, "app.local.yamusicrs.likes.SystemBars")?;
        env.call_static_method(class, "setLight", "(Landroid/app/Activity;Z)V", &[JValue::Object(activity), JValue::Bool(light.into())])?;
        Ok(())
    });
}

/// Высота статус-бара в dp.
pub fn status_bar_height() -> Option<f32> {
    with_env(|env, activity| {
        let res = env.call_method(activity, "getResources", "()Landroid/content/res/Resources;", &[])?.l()?;
        let name = env.new_string("status_bar_height")?;
        let kind = env.new_string("dimen")?;
        let package = env.new_string("android")?;
        let id = env
            .call_method(&res, "getIdentifier", "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)I", &[(&name).into(), (&kind).into(), (&package).into()])?
            .i()?;
        let px = env.call_method(&res, "getDimensionPixelSize", "(I)I", &[id.into()])?.i()?;
        let metrics = env.call_method(&res, "getDisplayMetrics", "()Landroid/util/DisplayMetrics;", &[])?.l()?;
        let density = env.get_field(&metrics, "density", "F")?.f()?;
        Ok(px as f32 / density)
    })
}

fn java_string(env: &mut JNIEnv, obj: JObject) -> jni::errors::Result<String> {
    Ok(env.get_string(&JString::from(obj))?.into())
}

/// Вызов Java из любого потока. Исключение Java гасится и превращается в None.
pub(crate) fn with_env<T>(f: impl FnOnce(&mut JNIEnv, &JObject) -> jni::errors::Result<T>) -> Option<T> {
    let app = PROCESS.get()?;
    let mut env = app.vm.attach_current_thread_permanently().ok()?;
    let res = env.with_local_frame(32, |env| {
        ACTIVITY.with(|a| f(env, a.get().unwrap_or(&app.context).as_obj()))
    });
    if env.exception_check().unwrap_or(true) {
        let _ = env.exception_clear();
        return None;
    }
    res.ok()
}

/// На нативных потоках FindClass по умолчанию видит только системные классы.
pub fn app_class<'a>(env: &mut JNIEnv<'a>, context: &JObject, name: &str) -> jni::errors::Result<JClass<'a>> {
    let loader = env.call_method(context, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?.l()?;
    let name = env.new_string(name)?;
    let class = env.call_method(loader, "loadClass", "(Ljava/lang/String;)Ljava/lang/Class;", &[(&name).into()])?.l()?;
    Ok(JClass::from(class))
}
