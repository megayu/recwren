use recwren_core::cli::exit;
use recwren_core::hotkey::{Action, Hotkey};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey};

/// Registers `hotkey` for `window`; failure means another program already owns it.
pub fn register(window: Option<HWND>, id: i32, hotkey: Hotkey) -> bool {
    unsafe {
        RegisterHotKey(
            window,
            id,
            HOT_KEY_MODIFIERS(u32::from(hotkey.mods)) | MOD_NOREPEAT,
            u32::from(hotkey.vk),
        )
        .is_ok()
    }
}

pub fn unregister(window: Option<HWND>, id: i32) {
    unsafe {
        let _ = UnregisterHotKey(window, id);
    }
}

/// `check-hotkeys`: a running Recwren instance also counts as "taken".
pub fn check(json: bool) -> i32 {
    let results: Vec<(Action, Hotkey, bool)> = Action::ALL
        .iter()
        .enumerate()
        .map(|(i, &action)| {
            let hotkey = action.default_hotkey();
            let free = register(None, i as i32 + 1, hotkey);
            if free {
                unregister(None, i as i32 + 1);
            }
            (action, hotkey, free)
        })
        .collect();
    if json {
        let items: Vec<String> = results
            .iter()
            .map(|(a, h, free)| format!("{{\"action\":\"{}\",\"hotkey\":\"{h}\",\"free\":{free}}}", a.name()))
            .collect();
        println!("{{\"hotkeys\":[{}]}}", items.join(","));
    } else {
        for (a, h, free) in &results {
            println!(
                "{:8} {:14} {}",
                a.name(),
                h.to_string(),
                if *free { "free" } else { "TAKEN" }
            );
        }
    }
    if results.iter().all(|r| r.2) {
        exit::OK
    } else {
        exit::FAILURE
    }
}
