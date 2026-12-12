//! The same Slint component is used by production and the isolated design demo.
use crate::{Theme, TrayMenu};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{
    cell::RefCell,
    ptr::null_mut,
    time::{Duration, Instant},
};
use windows_sys::Win32::Foundation::HWND;
thread_local! {
    static WINDOW:RefCell<Option<TrayMenu>>=const{RefCell::new(None)};
    static TIMER:slint::Timer=slint::Timer::default();
}
pub(crate) fn close() {
    TIMER.with(|t| t.stop());
    if let Some(w) = WINDOW.with(|w| w.borrow_mut().take()) {
        slint::Timer::single_shot(Duration::ZERO, move || {
            let _ = w.hide();
            drop(w);
        });
    }
}
pub(crate) fn show(threshold: u32, can_install: bool) -> bool {
    close();
    let pref = crate::app::APP
        .with(|a| a.borrow().as_ref().map(|a| a.borrow().settings.appearance))
        .unwrap_or_default();
    let (icon, work, scale) = crate::popup::anchor();
    let natural_height = (if pref.simple { 365.0_f32 } else { 410.0 })
        + if can_install {
            if pref.simple { 51.0 } else { 61.0 }
        } else {
            0.0
        };
    let height = natural_height.min(((work.bottom - work.top - 24) as f32 / scale).max(120.0));
    let physical = (
        (344.0 * scale).round() as i32,
        (height * scale).round() as i32,
    );
    let (x, y) = rustyram::trayicon::place(icon, work, physical);
    crate::popup::prepare_placement(Some((x, y, physical.0 as u32, physical.1 as u32)));
    let Ok(w) = TrayMenu::new() else {
        crate::popup::prepare_placement(None);
        return false;
    };
    w.set_fit_height(height);
    crate::appearance::apply(w.global::<Theme>(), pref);
    w.global::<Theme>().set_win10(rustyram::winsys::is_win10());
    w.set_pct(rustyram::mem::status().load_pct as i32);
    w.set_version(env!("CARGO_PKG_VERSION").into());
    w.set_can_install(can_install);
    let values = crate::settings_ui::choices(crate::settings_ui::THRESHOLDS, threshold);
    w.set_threshold_index(values.iter().position(|v| *v == threshold).unwrap_or(0) as i32);
    w.set_thresholds(ModelRc::new(VecModel::from(
        values
            .iter()
            .map(|v| {
                if *v == 0 {
                    "выкл".into()
                } else {
                    format!("{v} %").into()
                }
            })
            .collect::<Vec<_>>(),
    )));
    w.on_dismiss(close);
    w.on_action(|id| {
        close();
        crate::tray::dispatch_menu(id as usize);
    });
    w.on_threshold(move |i| {
        if let Some(value) = values.get(i as usize) {
            let id = 100 + *value as usize;
            close();
            crate::tray::dispatch_menu(id);
        }
    });
    // Place before first paint so the menu does not flash on another monitor.
    let shown = w.show();
    crate::popup::prepare_placement(None);
    if shown.is_err() {
        return false;
    }
    w.window().set_position(slint::PhysicalPosition::new(x, y));
    let h = crate::popup::hwnd_of(w.window()) as HWND;
    // SAFETY: this is the HWND of the live menu we just showed.
    unsafe {
        let dark = w.global::<Theme>().get_dark() as i32;
        let round = 2i32;
        windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            h,
            20,
            (&dark as *const i32).cast(),
            4,
        );
        windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            h,
            33,
            (&round as *const i32).cast(),
            4,
        );
        windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(h);
    }
    let weak = w.as_weak();
    let start = Instant::now();
    TIMER.with(|timer| {
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(150),
            move || {
                let Some(w) = weak.upgrade() else { return };
                let h = crate::popup::hwnd_of(w.window()) as HWND;
                // A Slint ComboBox's popup belongs to this UI window. Check its root owner too.
                unsafe {
                    use windows_sys::Win32::UI::WindowsAndMessaging::*;
                    let fg = GetForegroundWindow();
                    let owned = !fg.is_null() && GetAncestor(fg, GA_ROOTOWNER) == h;
                    if start.elapsed() > Duration::from_millis(400) && fg != h && !owned {
                        close();
                    }
                }
            },
        )
    });
    WINDOW.with(|s| *s.borrow_mut() = Some(w));
    true
}

pub(crate) fn high_contrast() -> bool {
    // HIGHCONTRASTW layout: cbSize, DWORD flags, pointer. No changes to the OS setting.
    #[repr(C)]
    struct HighContrast {
        size: u32,
        flags: u32,
        scheme: *mut u16,
    }
    let mut h = HighContrast {
        size: size_of::<HighContrast>() as u32,
        flags: 0,
        scheme: null_mut(),
    };
    // SAFETY: initialized output structure matches the documented HIGHCONTRASTW ABI.
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::SystemParametersInfoW(
            0x42,
            h.size,
            (&mut h as *mut HighContrast).cast(),
            0,
        ) == 0
            || h.flags & 1 != 0
    }
}
