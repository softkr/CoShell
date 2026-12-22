//! The window's glass (macOS): one of the system's own material views under everything the app
//! draws. What the app paints solid covers it; the side panel and the bars only tint it.
//!
//! It is AppKit's view, not a blur of ours, so it follows the window (it dims when another app
//! is in front) and the reader's Reduce Transparency setting by itself.

/// Lay the glass under the window, or, if it is there already, match it to the app's appearance.
#[cfg(target_os = "macos")]
pub fn apply<M: Send + 'static>() -> iced::Task<M> {
    use iced::window::{self, raw_window_handle::RawWindowHandle};
    window::oldest()
        .and_then(|id| {
            window::run(id, |w| {
                if let Ok(h) = w.window_handle()
                    && let RawWindowHandle::AppKit(h) = h.as_raw()
                {
                    // SAFETY: iced runs this on the main thread, with the window (and so its
                    // content view) alive.
                    unsafe { mac::lay(h.ns_view.as_ptr().cast(), crate::theme::is_light()) }
                }
            })
        })
        .discard()
}

/// Elsewhere the side panel and the bars are plain surfaces.
#[cfg(not(target_os = "macos"))]
pub fn apply<M: Send + 'static>() -> iced::Task<M> {
    iced::Task::none()
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::{class, msg_send};
    use objc2_foundation::{NSRect, NSString};

    // AppKit's constants, by their values.
    const MATERIAL_SIDEBAR: isize = 7;
    const BLEND_BEHIND_WINDOW: isize = 0;
    const STATE_FOLLOWS_WINDOW: isize = 0;
    const WIDTH_AND_HEIGHT_SIZABLE: usize = 2 | 16;
    const BELOW: isize = -1;
    const ID: &str = "coshell-glass";

    /// SAFETY: on the main thread; `content` is a window's live content view.
    pub unsafe fn lay(content: *mut AnyObject, light: bool) {
        unsafe {
            let frame: *mut AnyObject = msg_send![content, superview];
            if frame.is_null() {
                return;
            }
            let id = NSString::from_str(ID);
            let views: Retained<AnyObject> = msg_send![frame, subviews];
            let count: usize = msg_send![&*views, count];
            let laid = (0..count).find_map(|i| {
                let view: Retained<AnyObject> = msg_send![&*views, objectAtIndex: i];
                let name: Option<Retained<NSString>> = msg_send![&*view, identifier];
                (name.as_deref() == Some(&*id)).then_some(view)
            });
            let glass = match laid {
                Some(v) => v,
                None => {
                    // Liquid Glass where there is any (macOS 26), the sidebar's material before that.
                    let liquid = AnyClass::get(c"NSGlassEffectView");
                    let bounds: NSRect = msg_send![frame, bounds];
                    let view: *mut AnyObject = msg_send![liquid.unwrap_or(class!(NSVisualEffectView)), alloc];
                    let view: *mut AnyObject = msg_send![view, initWithFrame: bounds];
                    let Some(view) = Retained::from_raw(view) else { return };
                    let _: () = msg_send![&*view, setIdentifier: &*id];
                    let _: () = msg_send![&*view, setAutoresizingMask: WIDTH_AND_HEIGHT_SIZABLE];
                    if liquid.is_none() {
                        let _: () = msg_send![&*view, setMaterial: MATERIAL_SIDEBAR];
                        let _: () = msg_send![&*view, setBlendingMode: BLEND_BEHIND_WINDOW];
                        let _: () = msg_send![&*view, setState: STATE_FOLLOWS_WINDOW];
                    }
                    let _: () = msg_send![frame, addSubview: &*view, positioned: BELOW, relativeTo: content];
                    view
                }
            };
            let name = NSString::from_str(if light { "NSAppearanceNameAqua" } else { "NSAppearanceNameDarkAqua" });
            let look: Option<Retained<AnyObject>> = msg_send![class!(NSAppearance), appearanceNamed: &*name];
            let _: () = msg_send![&*glass, setAppearance: look.as_deref()];
        }
    }
}
