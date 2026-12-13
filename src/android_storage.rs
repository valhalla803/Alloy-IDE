//! Android storage permissions JNI bridge (MANAGE_EXTERNAL_STORAGE for API 30+ and runtime storage perms for API < 30).

use std::path::PathBuf;

#[cfg(target_os = "android")]
mod imp {
    use std::path::PathBuf;
    use std::sync::OnceLock;

    use jni::JavaVM;
    use jni::objects::{GlobalRef, JObject, JString, JValue};
    use slint::android::android_activity::AndroidApp;

    struct AndroidBridge {
        vm: JavaVM,
        activity: GlobalRef,
    }

    static BRIDGE: OnceLock<AndroidBridge> = OnceLock::new();

    /// Captures JavaVM and a GlobalRef to NativeActivity before Slint consumes `AndroidApp`.
    pub fn init(app: &AndroidApp) {
        let vm_ptr = app.vm_as_ptr();
        let activity_ptr = app.activity_as_ptr();
        if vm_ptr.is_null() || activity_ptr.is_null() {
            return;
        }
        // SAFETY: Pointers come directly from AndroidApp prior to Slint initialization.
        let Ok(vm) = (unsafe { JavaVM::from_raw(vm_ptr.cast()) }) else { return; };
        let Ok(env) = vm.attach_current_thread() else { return; };
        // SAFETY: Borrowed NativeActivity jobject is valid while `android_main` is initializing.
        let local_act = unsafe { JObject::from_raw(activity_ptr.cast()) };
        let Ok(activity) = env.new_global_ref(&local_act) else { return; };
        drop(env);
        let _ = BRIDGE.set(AndroidBridge { vm, activity });
    }

    /// Returns true if storage access is granted (MANAGE_EXTERNAL_STORAGE on API 30+, runtime perms on API < 30).
    pub fn has_all_files_access() -> bool {
        let Some(bridge) = BRIDGE.get() else { return false; };
        let Ok(mut env) = bridge.vm.attach_current_thread() else { return false; };
        let sdk = sdk_int(&mut env);
        if sdk < 30 {
            return has_legacy_storage_permissions(&mut env, bridge.activity.as_obj());
        }
        let granted = env
            .call_static_method("android/os/Environment", "isExternalStorageManager", "()Z", &[])
            .and_then(|v| v.z())
            .unwrap_or(false);
        let _ = env.exception_clear();
        granted
    }

    /// Requests All Files Access (API 30+) or runtime READ/WRITE_EXTERNAL_STORAGE (API < 30).
    pub fn request_all_files_access() -> Result<(), String> {
        let Some(bridge) = BRIDGE.get() else {
            return Err("Android bridge not initialized".to_string());
        };
        let mut env = bridge
            .vm
            .attach_current_thread()
            .map_err(|e| format!("JNI attach failed: {e}"))?;
        let sdk = sdk_int(&mut env);
        if sdk < 30 {
            return request_legacy_storage_permissions(&mut env, bridge.activity.as_obj());
        }

        let pkg_obj = env
            .call_method(bridge.activity.as_obj(), "getPackageName", "()Ljava/lang/String;", &[])
            .and_then(|v| v.l())
            .map_err(|e| format!("getPackageName failed: {e}"))?;
        let pkg_jstr = JString::from(pkg_obj);
        let pkg_name: String = env
            .get_string(&pkg_jstr)
            .map_err(|e| format!("reading package name failed: {e}"))?
            .into();

        let action_specific = env
            .new_string("android.settings.MANAGE_APP_ALL_FILES_ACCESS_PERMISSION")
            .map_err(|e| format!("new_string failed: {e}"))?;
        let uri_str = env
            .new_string(format!("package:{pkg_name}"))
            .map_err(|e| format!("new_string uri failed: {e}"))?;
        let uri_obj = env
            .call_static_method(
                "android/net/Uri",
                "parse",
                "(Ljava/lang/String;)Landroid/net/Uri;",
                &[JValue::Object(&uri_str)],
            )
            .and_then(|v| v.l())
            .map_err(|e| format!("Uri.parse failed: {e}"))?;

        let intent = env
            .new_object(
                "android/content/Intent",
                "(Ljava/lang/String;Landroid/net/Uri;)V",
                &[JValue::Object(&action_specific), JValue::Object(&uri_obj)],
            )
            .map_err(|e| format!("Intent ctor failed: {e}"))?;

        let started = env.call_method(
            bridge.activity.as_obj(),
            "startActivity",
            "(Landroid/content/Intent;)V",
            &[JValue::Object(&intent)],
        );
        if started.is_ok() {
            return Ok(());
        }

        // Fallback to general All Files Access settings page on OEM ROMs.
        let _ = env.exception_clear();
        let action_general = env
            .new_string("android.settings.MANAGE_ALL_FILES_ACCESS_PERMISSION")
            .map_err(|e| format!("fallback string failed: {e}"))?;
        let fallback_intent = env
            .new_object(
                "android/content/Intent",
                "(Ljava/lang/String;)V",
                &[JValue::Object(&action_general)],
            )
            .map_err(|e| format!("fallback Intent failed: {e}"))?;
        env.call_method(
            bridge.activity.as_obj(),
            "startActivity",
            "(Landroid/content/Intent;)V",
            &[JValue::Object(&fallback_intent)],
        )
        .map_err(|e| {
            let _ = env.exception_clear();
            format!("startActivity failed: {e}")
        })?;
        Ok(())
    }

    fn has_legacy_storage_permissions(env: &mut jni::JNIEnv<'_>, activity: &JObject<'_>) -> bool {
        let perms = [
            "android.permission.READ_EXTERNAL_STORAGE",
            "android.permission.WRITE_EXTERNAL_STORAGE",
        ];
        for perm in perms {
            let Ok(jperm) = env.new_string(perm) else { return false; };
            let granted = env
                .call_method(
                    activity,
                    "checkSelfPermission",
                    "(Ljava/lang/String;)I",
                    &[JValue::Object(&jperm)],
                )
                .and_then(|v| v.i())
                .map(|code| code == 0)
                .unwrap_or(false);
            let _ = env.exception_clear();
            if !granted {
                return false;
            }
        }
        true
    }

    fn request_legacy_storage_permissions(
        env: &mut jni::JNIEnv<'_>,
        activity: &JObject<'_>,
    ) -> Result<(), String> {
        let string_cls = env
            .find_class("java/lang/String")
            .map_err(|e| format!("find String class failed: {e}"))?;
        let init_str = env
            .new_string("")
            .map_err(|e| format!("new_string failed: {e}"))?;
        let arr = env
            .new_object_array(2, string_cls, &init_str)
            .map_err(|e| format!("new_object_array failed: {e}"))?;
        let read_p = env
            .new_string("android.permission.READ_EXTERNAL_STORAGE")
            .map_err(|e| format!("new_string read failed: {e}"))?;
        let write_p = env
            .new_string("android.permission.WRITE_EXTERNAL_STORAGE")
            .map_err(|e| format!("new_string write failed: {e}"))?;
        env.set_object_array_element(&arr, 0, read_p)
            .map_err(|e| format!("set array[0] failed: {e}"))?;
        env.set_object_array_element(&arr, 1, write_p)
            .map_err(|e| format!("set array[1] failed: {e}"))?;
        let arr_obj = JObject::from(arr);
        env.call_method(
            activity,
            "requestPermissions",
            "([Ljava/lang/String;I)V",
            &[JValue::Object(&arr_obj), JValue::Int(1001)],
        )
        .map_err(|e| {
            let _ = env.exception_clear();
            format!("requestPermissions failed: {e}")
        })?;
        Ok(())
    }

    /// Resolves `/storage/emulated/0` via `Environment.getExternalStorageDirectory()`.
    pub fn external_storage_root() -> PathBuf {
        if let Some(bridge) = BRIDGE.get() {
            if let Ok(mut env) = bridge.vm.attach_current_thread() {
                if let Ok(dir_obj) = env
                    .call_static_method(
                        "android/os/Environment",
                        "getExternalStorageDirectory",
                        "()Ljava/io/File;",
                        &[],
                    )
                    .and_then(|v| v.l())
                {
                    if let Ok(path_obj) = env
                        .call_method(&dir_obj, "getAbsolutePath", "()Ljava/lang/String;", &[])
                        .and_then(|v| v.l())
                    {
                        let jstr = JString::from(path_obj);
                        if let Ok(rust_str) = env.get_string(&jstr) {
                            let p: String = rust_str.into();
                            if !p.is_empty() {
                                return PathBuf::from(p);
                            }
                        }
                    }
                }
                let _ = env.exception_clear();
            }
        }
        PathBuf::from("/storage/emulated/0")
    }

    pub fn with_bridge<R>(f: impl FnOnce(&mut jni::JNIEnv<'_>, &JObject<'_>) -> R) -> Option<R> {
        let bridge = BRIDGE.get()?;
        let mut env = bridge.vm.attach_current_thread().ok()?;
        Some(f(&mut env, bridge.activity.as_obj()))
    }

    fn sdk_int(env: &mut jni::JNIEnv<'_>) -> i32 {
        let sdk = env
            .get_static_field("android/os/Build$VERSION", "SDK_INT", "I")
            .and_then(|v| v.i())
            .unwrap_or(30);
        let _ = env.exception_clear();
        sdk
    }
}

#[cfg(target_os = "android")]
pub fn init_android_storage(app: &slint::android::android_activity::AndroidApp) {
    imp::init(app);
}

#[cfg(target_os = "android")]
pub fn has_all_files_access() -> bool {
    imp::has_all_files_access()
}

#[cfg(target_os = "android")]
pub fn request_all_files_access() -> Result<(), String> {
    imp::request_all_files_access()
}

#[cfg(target_os = "android")]
pub fn external_storage_root() -> PathBuf {
    imp::external_storage_root()
}

#[cfg(target_os = "android")]
pub fn with_android_bridge<R>(f: impl FnOnce(&mut jni::JNIEnv<'_>, &jni::objects::JObject<'_>) -> R) -> Option<R> {
    imp::with_bridge(f)
}

#[cfg(not(target_os = "android"))]
pub fn has_all_files_access() -> bool {
    true
}

#[cfg(not(target_os = "android"))]
pub fn request_all_files_access() -> Result<(), String> {
    Ok(())
}

#[cfg(not(target_os = "android"))]
pub fn external_storage_root() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

