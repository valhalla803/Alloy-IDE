//! JNI bridge for starting/stopping `BackgroundRunService` and opening Android notification settings.

#[cfg(target_os = "android")]
mod imp {
    use jni::objects::{JObject, JString, JValue};

    use crate::android_storage::with_android_bridge;

    /// Checks notification status; if disabled, opens App Notification Settings.
    /// Returns a short user-facing status string for the toast.
    pub fn request_notification_permission() -> String {
        let Some(msg) = with_android_bridge(|env, act| {
            if are_notifications_enabled(env, act) {
                return "Background Run: ON".to_string();
            }
            let Some(pkg) = get_package_name(env, act) else {
                let _ = env.exception_clear();
                return "BG: cannot read package name".to_string();
            };
            match open_notification_settings(env, act, &pkg) {
                Ok(()) => "Background Run: ON — enable notifications".to_string(),
                Err(err1) => {
                    let _ = env.exception_clear();
                    match open_app_details(env, act, &pkg) {
                        Ok(()) => "Background Run: ON — enable notifications".to_string(),
                        Err(err2) => {
                            let _ = env.exception_clear();
                            format!("BG settings err: {err1} / {err2}")
                        }
                    }
                }
            }
        }) else {
            return "BG: Android bridge not ready".to_string();
        };
        msg
    }

    fn take_java_exception(env: &mut jni::JNIEnv<'_>) -> String {
        if let Ok(ex) = env.exception_occurred() {
            if !ex.is_null() {
                let _ = env.exception_clear();
                if let Ok(s_obj) = env
                    .call_method(&ex, "toString", "()Ljava/lang/String;", &[])
                    .and_then(|v| v.l())
                {
                    let js = JString::from(s_obj);
                    if let Ok(rs) = env.get_string(&js) {
                        return rs.into();
                    }
                }
            }
        }
        let _ = env.exception_clear();
        "unknown Java exception".to_string()
    }

    fn open_notification_settings(
        env: &mut jni::JNIEnv<'_>,
        act: &JObject<'_>,
        pkg: &str,
    ) -> Result<(), String> {
        let action = env
            .new_string("android.settings.APP_NOTIFICATION_SETTINGS")
            .map_err(|e| format!("str:{e}"))?;
        let k_pkg = env
            .new_string("android.provider.extra.APP_PACKAGE")
            .map_err(|e| format!("str:{e}"))?;
        let k_legacy = env.new_string("app_package").map_err(|e| format!("str:{e}"))?;
        let v_pkg = env.new_string(pkg).map_err(|e| format!("str:{e}"))?;

        let intent = env
            .new_object(
                "android/content/Intent",
                "(Ljava/lang/String;)V",
                &[JValue::Object(&action)],
            )
            .map_err(|e| format!("intent:{e}"))?;
        let _ = env.call_method(
            &intent,
            "putExtra",
            "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;",
            &[JValue::Object(&k_pkg), JValue::Object(&v_pkg)],
        );
        let _ = env.call_method(
            &intent,
            "putExtra",
            "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;",
            &[JValue::Object(&k_legacy), JValue::Object(&v_pkg)],
        );
        let _ = env.call_method(
            &intent,
            "addFlags",
            "(I)Landroid/content/Intent;",
            &[JValue::Int(0x1000_0000)],
        );
        env.call_method(
            act,
            "startActivity",
            "(Landroid/content/Intent;)V",
            &[JValue::Object(&intent)],
        )
        .map(|_| ())
        .map_err(|_| take_java_exception(env))
    }

    fn open_app_details(
        env: &mut jni::JNIEnv<'_>,
        act: &JObject<'_>,
        pkg: &str,
    ) -> Result<(), String> {
        let action = env
            .new_string("android.settings.APPLICATION_DETAILS_SETTINGS")
            .map_err(|e| format!("str:{e}"))?;
        let uri_s = env
            .new_string(format!("package:{pkg}"))
            .map_err(|e| format!("str:{e}"))?;
        let uri = env
            .call_static_method(
                "android/net/Uri",
                "parse",
                "(Ljava/lang/String;)Landroid/net/Uri;",
                &[JValue::Object(&uri_s)],
            )
            .and_then(|v| v.l())
            .map_err(|e| format!("uri:{e}"))?;
        let intent = env
            .new_object(
                "android/content/Intent",
                "(Ljava/lang/String;Landroid/net/Uri;)V",
                &[JValue::Object(&action), JValue::Object(&uri)],
            )
            .map_err(|e| format!("intent:{e}"))?;
        let _ = env.call_method(
            &intent,
            "addFlags",
            "(I)Landroid/content/Intent;",
            &[JValue::Int(0x1000_0000)],
        );
        env.call_method(
            act,
            "startActivity",
            "(Landroid/content/Intent;)V",
            &[JValue::Object(&intent)],
        )
        .map(|_| ())
        .map_err(|_| take_java_exception(env))
    }

    fn are_notifications_enabled(env: &mut jni::JNIEnv<'_>, act: &JObject<'_>) -> bool {
        let Ok(svc_name) = env.new_string("notification") else {
            return false;
        };
        let Ok(nm) = env
            .call_method(
                act,
                "getSystemService",
                "(Ljava/lang/String;)Ljava/lang/Object;",
                &[JValue::Object(&svc_name)],
            )
            .and_then(|v| v.l())
        else {
            let _ = env.exception_clear();
            return false;
        };
        if nm.is_null() {
            return false;
        }
        let enabled = env
            .call_method(&nm, "areNotificationsEnabled", "()Z", &[])
            .and_then(|v| v.z())
            .unwrap_or(false);
        let _ = env.exception_clear();
        enabled
    }

    /// Starts `com.alloy.ide.BackgroundRunService` as a foreground service with `label`.
    pub fn start_service(label: &str) -> Result<String, String> {
        let Some(res) = with_android_bridge(|env, act| {
            let intent = build_service_intent(env, act, Some(label))
                .ok_or_else(|| "failed to build service intent".to_string())?;
            let sdk = sdk_int(env);
            let method = if sdk >= 26 {
                "startForegroundService"
            } else {
                "startService"
            };
            let call = env.call_method(
                act,
                method,
                "(Landroid/content/Intent;)Landroid/content/ComponentName;",
                &[JValue::Object(&intent)],
            );
            match call.and_then(|v| v.l()) {
                Ok(cn) if cn.is_null() => Err(format!("{method} returned null")),
                Ok(cn) => {
                    let name = env
                        .call_method(&cn, "flattenToShortString", "()Ljava/lang/String;", &[])
                        .and_then(|v| v.l())
                        .ok()
                        .and_then(|o| env.get_string(&JString::from(o)).ok().map(Into::into))
                        .unwrap_or_else(|| "started".to_string());
                    let _ = env.exception_clear();
                    Ok(name)
                }
                Err(_) => Err(format!("{method}: {}", take_java_exception(env))),
            }
        }) else {
            return Err("Android bridge not ready".to_string());
        };
        res
    }

    /// Stops `com.alloy.ide.BackgroundRunService` and releases its notification & WakeLock.
    pub fn stop_service() {
        let _ = with_android_bridge(|env, act| {
            let Some(intent) = build_service_intent(env, act, None) else {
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
        });
    }

    fn get_package_name(env: &mut jni::JNIEnv<'_>, act: &JObject<'_>) -> Option<String> {
        let pkg_obj = env
            .call_method(act, "getPackageName", "()Ljava/lang/String;", &[])
            .and_then(|v| v.l())
            .ok()?;
        let pkg_jstr = JString::from(pkg_obj);
        env.get_string(&pkg_jstr).ok().map(Into::into)
    }

    fn build_service_intent<'a>(
        env: &mut jni::JNIEnv<'a>,
        act: &JObject<'_>,
        label: Option<&str>,
    ) -> Option<JObject<'a>> {
        let pkg_name = get_package_name(env, act)?;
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
pub fn request_notification_permission() -> String {
    imp::request_notification_permission()
}

#[cfg(target_os = "android")]
pub fn start_background_service(label: &str) -> Result<String, String> {
    imp::start_service(label)
}

#[cfg(target_os = "android")]
pub fn stop_background_service() {
    imp::stop_service();
}

#[cfg(not(target_os = "android"))]
pub fn request_notification_permission() -> String {
    "Background Run: ON".to_string()
}

#[cfg(not(target_os = "android"))]
pub fn start_background_service(_label: &str) -> Result<String, String> {
    Ok("host".to_string())
}

#[cfg(not(target_os = "android"))]
pub fn stop_background_service() {}
