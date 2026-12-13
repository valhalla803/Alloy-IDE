//! JNI bridge for starting/stopping `BackgroundRunService` and requesting Android 13+ notification permission.

#[cfg(target_os = "android")]
mod imp {
    use std::sync::OnceLock;

    use jni::JavaVM;
    use jni::objects::{GlobalRef, JObject, JString, JValue};
    use slint::android::android_activity::AndroidApp;

    struct BgBridge {
        vm: JavaVM,
        activity: GlobalRef,
    }

    static BG_BRIDGE: OnceLock<BgBridge> = OnceLock::new();

    /// Captures JavaVM and NativeActivity GlobalRef for foreground service intents.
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
        let _ = BG_BRIDGE.set(BgBridge { vm, activity });
    }

    /// Requests POST_NOTIFICATIONS runtime permission on Android 13+ (API 33+) if not granted.
    pub fn request_notification_permission() {
        let Some(bridge) = BG_BRIDGE.get() else { return; };
        let Ok(mut env) = bridge.vm.attach_current_thread() else { return; };
        if sdk_int(&mut env) < 33 {
            return;
        }
        let act = bridge.activity.as_obj();
        let Ok(jperm) = env.new_string("android.permission.POST_NOTIFICATIONS") else { return; };
        let granted = env
            .call_method(act, "checkSelfPermission", "(Ljava/lang/String;)I", &[JValue::Object(&jperm)])
            .and_then(|v| v.i())
            .map(|c| c == 0)
            .unwrap_or(false);
        let _ = env.exception_clear();
        if granted {
            return;
        }
        if let (Ok(str_cls), Ok(empty)) = (env.find_class("java/lang/String"), env.new_string("")) {
            if let Ok(arr) = env.new_object_array(1, str_cls, &empty) {
                let _ = env.set_object_array_element(&arr, 0, jperm);
                let arr_obj = JObject::from(arr);
                let _ = env.call_method(
                    act,
                    "requestPermissions",
                    "([Ljava/lang/String;I)V",
                    &[JValue::Object(&arr_obj), JValue::Int(1002)],
                );
            }
        }
        let _ = env.exception_clear();
    }

    /// Starts `com.alloy.ide.BackgroundRunService` as a foreground service with `label`.
    pub fn start_service(label: &str) {
        let Some(bridge) = BG_BRIDGE.get() else { return; };
        let Ok(mut env) = bridge.vm.attach_current_thread() else { return; };
        let act = bridge.activity.as_obj();
        let Some(intent) = build_service_intent(&mut env, act, Some(label)) else {
            let _ = env.exception_clear();
            return;
        };
        let sdk = sdk_int(&mut env);
        let method = if sdk >= 26 { "startForegroundService" } else { "startService" };
        let _ = env.call_method(
            act,
            method,
            "(Landroid/content/Intent;)Landroid/content/ComponentName;",
            &[JValue::Object(&intent)],
        );
        let _ = env.exception_clear();
    }

    /// Stops `com.alloy.ide.BackgroundRunService` and releases its notification & WakeLock.
    pub fn stop_service() {
        let Some(bridge) = BG_BRIDGE.get() else { return; };
        let Ok(mut env) = bridge.vm.attach_current_thread() else { return; };
        let act = bridge.activity.as_obj();
        let Some(intent) = build_service_intent(&mut env, act, None) else {
            let _ = env.exception_clear();
            return;
        };
        let _ = env.call_method(
            act,
            "stopService",
            "(Landroid/content/Intent;)Z",
            &[JValue::Object(&intent)],
        );
        let _ = env.exception_clear();
    }

    fn build_service_intent<'a>(
        env: &mut jni::JNIEnv<'a>,
        act: &JObject<'_>,
        label: Option<&str>,
    ) -> Option<JObject<'a>> {
        let pkg_obj = env
            .call_method(act, "getPackageName", "()Ljava/lang/String;", &[])
            .and_then(|v| v.l())
            .ok()?;
        let pkg_jstr = JString::from(pkg_obj);
        let pkg_name: String = env.get_string(&pkg_jstr).ok()?.into();

        let intent = env.new_object("android/content/Intent", "()V", &[]).ok()?;
        let jpkg = env.new_string(&pkg_name).ok()?;
        let jcls = env.new_string("com.alloy.ide.BackgroundRunService").ok()?;
        let _ = env
            .call_method(
                &intent,
                "setClassName",
                "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;",
                &[JValue::Object(&jpkg), JValue::Object(&jcls)],
            )
            .ok()?;

        if let Some(text) = label {
            let jkey = env.new_string("label").ok()?;
            let jval = env.new_string(text).ok()?;
            let _ = env.call_method(
                &intent,
                "putExtra",
                "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;",
                &[JValue::Object(&jkey), JValue::Object(&jval)],
            );
        }
        Some(intent)
    }

    fn sdk_int(env: &mut jni::JNIEnv<'_>) -> i32 {
        let sdk = env
            .get_static_field("android/os/Build$VERSION", "SDK_INT", "I")
            .and_then(|v| v.i())
            .unwrap_or(28);
        let _ = env.exception_clear();
        sdk
    }
}

#[cfg(target_os = "android")]
pub fn init_android_bg(app: &slint::android::android_activity::AndroidApp) {
    imp::init(app);
}

#[cfg(target_os = "android")]
pub fn request_notification_permission() {
    imp::request_notification_permission();
}

#[cfg(target_os = "android")]
pub fn start_background_service(label: &str) {
    imp::start_service(label);
}

#[cfg(target_os = "android")]
pub fn stop_background_service() {
    imp::stop_service();
}

#[cfg(not(target_os = "android"))]
pub fn request_notification_permission() {}

#[cfg(not(target_os = "android"))]
pub fn start_background_service(_label: &str) {}

#[cfg(not(target_os = "android"))]
pub fn stop_background_service() {}
