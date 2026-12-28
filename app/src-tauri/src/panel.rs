//! The macOS menu bar drop-down: a small borderless window whose top edge rises in a curve
//! into the menu bar, under the icon that opened it.
//!
//! The window is wider and taller than the card it draws, because the shadow and the curve
//! are painted by the page. The sizes below are shared with `app/src/panel.css`.

use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Rect, WebviewUrl,
    WebviewWindowBuilder, WindowEvent,
};

const LABEL: &str = "panel";
/// Width of the card.
const CARD: f64 = 340.0;
/// Room around the card for its shadow (left, right, bottom).
const SHADOW: f64 = 28.0;
/// How far the curve rises into the menu bar.
const RISE: f64 = 9.0;
/// The card keeps this far from the screen's sides.
const EDGE: f64 = 8.0;
/// The curve's centre stays this far from the card's sides, so it never runs off a corner.
const CURVE_EDGE: f64 = 44.0;

/// When the drop-down last closed. Clicking the icon while it is open first takes the focus
/// away (which closes it) and then arrives as a click, which must not open it again.
#[derive(Default)]
struct ClosedAt(Mutex<Option<Instant>>);

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    app.manage(ClosedAt::default());
    let win = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("panel.html".into()))
        .title("KestremDM")
        .inner_size(CARD + 2.0 * SHADOW, 360.0)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(false)
        .skip_taskbar(true)
        .visible_on_all_workspaces(true)
        .accept_first_mouse(true)
        .focused(false)
        .visible(false)
        .build()?;
    raise_above_menu_bar(&win);
    let handle = app.clone();
    win.on_window_event(move |event| match event {
        WindowEvent::Focused(false) => close(&handle),
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            close(&handle);
        }
        _ => {}
    });
    Ok(())
}

/// Normal windows sit below the menu bar, which would cut the curve off.
fn raise_above_menu_bar(win: &tauri::WebviewWindow) {
    use objc2::{msg_send, runtime::AnyObject};
    const STATUS_WINDOW_LEVEL: isize = 25; // the menu bar itself is 24
    const FULL_SCREEN_AUXILIARY: usize = 1 << 8; // also opens over a full-screen app
    let Ok(ptr) = win.ns_window() else { return };
    let ns = ptr as *mut AnyObject;
    // SAFETY: `ns` is this window's live NSWindow, and `create` runs on the main thread.
    unsafe {
        let _: () = msg_send![ns, setLevel: STATUS_WINDOW_LEVEL];
        let behaviour: usize = msg_send![ns, collectionBehavior];
        let _: () = msg_send![ns, setCollectionBehavior: behaviour | FULL_SCREEN_AUXILIARY];
    }
}

/// Where the card goes, and where along it the curve sits: (card's left edge, curve centre).
fn place(icon_x: f64, screen_left: f64, screen_right: f64) -> (f64, f64) {
    let rightmost = (screen_right - CARD - EDGE).max(screen_left + EDGE);
    let left = (icon_x - CARD / 2.0).clamp(screen_left + EDGE, rightmost);
    (left, (icon_x - left).clamp(CURVE_EDGE, CARD - CURVE_EDGE))
}

pub fn toggle(app: &AppHandle, icon: Rect) {
    let Some(win) = app.get_webview_window(LABEL) else { return };
    if win.is_visible().unwrap_or(false) {
        close(app);
        return;
    }
    let just_closed = app
        .state::<ClosedAt>()
        .0
        .lock()
        .ok()
        .and_then(|t| *t)
        .is_some_and(|t| t.elapsed() < Duration::from_millis(250));
    if just_closed {
        return;
    }

    let pos = icon.position.to_physical::<f64>(1.0);
    let size = icon.size.to_physical::<f64>(1.0);
    let centre = pos.x + size.width / 2.0;
    let screens = app.available_monitors().unwrap_or_default();
    let on = |m: &&tauri::Monitor| {
        let (p, s) = (m.position(), m.size());
        centre >= p.x as f64
            && centre < p.x as f64 + s.width as f64
            && pos.y >= p.y as f64 - 1.0
            && pos.y < p.y as f64 + s.height as f64
    };
    let Some(screen) = screens.iter().find(on).or(screens.first()) else { return };
    let scale = screen.scale_factor();
    let left = screen.position().x as f64 / scale;
    let right = left + screen.size().width as f64 / scale;
    let (card, curve) = place(centre / scale, left, right);
    let bar_bottom = (pos.y + size.height) / scale;

    let _ = win.set_position(LogicalPosition::new(card - SHADOW, bar_bottom - RISE));
    let _ = win.emit_to(LABEL, "panel:open", curve);
    let _ = win.show();
    let _ = win.set_focus();
}

pub fn close(app: &AppHandle) {
    let Some(win) = app.get_webview_window(LABEL) else { return };
    if !win.is_visible().unwrap_or(false) {
        return;
    }
    if let Ok(mut t) = app.state::<ClosedAt>().0.lock() {
        *t = Some(Instant::now());
    }
    let _ = win.hide();
    let _ = win.emit_to(LABEL, "panel:close", ());
}

/// The page measures its card; the window follows, so clicks beside it reach what is below.
pub fn fit(app: &AppHandle, card_height: f64) {
    if let Some(win) = app.get_webview_window(LABEL) {
        let height = card_height.clamp(80.0, 640.0) + RISE + SHADOW;
        let _ = win.set_size(LogicalSize::new(CARD + 2.0 * SHADOW, height));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_curve_stays_under_the_icon() {
        // Middle of the screen: card centred on the icon.
        assert_eq!(place(800.0, 0.0, 1512.0), (630.0, 170.0));
        // Near the right side the card stops at the edge and the curve moves along it.
        let (left, curve) = place(1400.0, 0.0, 1512.0);
        assert_eq!(left, 1512.0 - CARD - EDGE);
        assert_eq!(left + curve, 1400.0);
        // A second screen to the left has negative coordinates.
        let (left, curve) = place(-900.0, -1920.0, 0.0);
        assert_eq!(left + curve, -900.0);
        // In the very corner the curve stops before the card's rounded corner.
        assert_eq!(place(1510.0, 0.0, 1512.0).1, CARD - CURVE_EDGE);
    }
}
