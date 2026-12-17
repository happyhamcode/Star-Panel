//! What only Android needs: the entry point, screen on, and both system bars hidden.

use jni::objects::{JObject, JValue};
use winit::platform::android::activity::{AndroidApp, WindowManagerFlags as Flags};

#[no_mangle]
fn android_main(app: AndroidApp) {
    app.set_window_flags(Flags::KEEP_SCREEN_ON | Flags::FULLSCREEN, Flags::empty());
    hide_bars(&app);
    let Some(data) = app.internal_data_path() else {
        eprintln!("star-panel-mfd: no data folder");
        return;
    };
    let options = eframe::NativeOptions { android_app: Some(app), ..Default::default() };
    if let Err(e) = crate::run(options, data) {
        eprintln!("star-panel-mfd: {e}");
    }
}

/// Immersive mode. Views may only be touched from Java's main thread.
fn hide_bars(app: &AndroidApp) {
    let a = app.clone();
    app.run_on_java_main_thread(Box::new(move || {
        if let Err(e) = set_immersive(&a) {
            eprintln!("star-panel-mfd: full screen: {e}");
        }
    }));
}

fn set_immersive(app: &AndroidApp) -> jni::errors::Result<()> {
    // SAFETY: both pointers come from the running activity and outlive this call
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) }?;
    let mut env = vm.attach_current_thread()?;
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
    let window = env.call_method(&activity, "getWindow", "()Landroid/view/Window;", &[])?.l()?;
    let view = env.call_method(&window, "getDecorView", "()Landroid/view/View;", &[])?.l()?;
    // View.SYSTEM_UI_FLAG_: layout stable / hide nav / fullscreen, hide nav, fullscreen, sticky
    let flags = 0x100 | 0x200 | 0x400 | 0x2 | 0x4 | 0x1000;
    env.call_method(&view, "setSystemUiVisibility", "(I)V", &[JValue::Int(flags)])?;
    Ok(())
}
