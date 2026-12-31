//! Cached per-user Focus mode preferences and its Start-button settings menu.
use std::sync::{OnceLock, atomic::{AtomicBool, AtomicU8, Ordering::Relaxed}};
use crate::fly::{self, MItem};

const KEY: &str = r"HKCU\Software\WinRust\Enhancements";

struct Preferences {
    enabled: AtomicBool,
    strength: AtomicU8,
    start_strength: AtomicU8,
}

fn preferences() -> &'static Preferences {
    static PREFS: OnceLock<Preferences> = OnceLock::new();
    PREFS.get_or_init(|| {
        let read = |name, default| winrust_common::reg::get_dword(KEY, name).unwrap_or(default);
        Preferences {
            enabled: AtomicBool::new(read("FocusMode", u32::from(std::env::var_os("WINRUST_START_TRIAL").is_some_and(|v| v == "1"))) != 0),
            strength: AtomicU8::new(read("FocusStrength", 45).min(100) as u8),
            start_strength: AtomicU8::new(read("FocusStartStrength", 65).min(100) as u8),
        }
    })
}

pub(crate) fn enabled() -> bool { preferences().enabled.load(Relaxed) }
pub(crate) fn strength() -> u8 { preferences().strength.load(Relaxed) }
pub(crate) fn start_strength() -> u8 { preferences().start_strength.load(Relaxed) }

fn save(name: &str, value: u32) {
    if !winrust_common::reg::set_dword(KEY, name, value) {
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR};
            MessageBoxW(std::ptr::null_mut(), crate::wide(t!("Не удалось сохранить параметр", "Could not save setting")).as_ptr(),
                crate::wide(label()).as_ptr(), MB_ICONERROR);
        }
    }
}

pub(crate) fn toggle() {
    let value = !preferences().enabled.fetch_xor(true, Relaxed);
    save("FocusMode", u32::from(value));
}

pub(crate) fn label() -> &'static str {
    t!("Режим фокусировки", "Focus mode", ja: "フォーカスモード", pt: "Modo de foco", zh: "专注模式", tw: "專注模式", uk: "Режим фокусування", es: "Modo de enfoque", fr: "Mode concentration", de: "Fokusmodus", tr: "Odak modu", ar: "وضع التركيز", pl: "Tryb skupienia")
}

fn dim_label(start: bool) -> &'static str {
    if start { t!("Затемнение при открытом Пуске", "Dim while Start is open", ja: "スタート表示中の暗さ", pt: "Escurecer com Iniciar aberto", zh: "开始菜单打开时变暗", tw: "開始功能表開啟時變暗", uk: "Затемнення з відкритим Пуском", es: "Atenuar con Inicio abierto", fr: "Atténuation avec Démarrer ouvert", de: "Abdunkeln bei geöffnetem Start", tr: "Başlat açıkken karart", ar: "التعتيم عند فتح ابدأ", pl: "Przyciemnienie przy otwartym Start") }
    else { t!("Сила затемнения", "Dim strength", ja: "暗さ", pt: "Intensidade do escurecimento", zh: "变暗强度", tw: "變暗強度", uk: "Сила затемнення", es: "Intensidad de atenuación", fr: "Intensité d’atténuation", de: "Abdunkelung", tr: "Karartma düzeyi", ar: "شدة التعتيم", pl: "Siła przyciemnienia") }
}

pub(crate) fn menu(cx: i32) {
    let key = winrust_common::shortcuts::get(winrust_common::shortcuts::Action::BarFocusMode);
    let mut toggle_item = MItem::new(t!("Включено", "Enabled", ja: "有効", pt: "Ativado", zh: "启用", tw: "啟用", uk: "Увімкнено", es: "Activado", fr: "Activé", de: "Aktiviert", tr: "Etkin", ar: "مفعّل", pl: "Włączony")).on(enabled());
    if !key.is_none() { toggle_item = toggle_item.hint(key.display()); }
    let items = vec![
        toggle_item,
        MItem::new(dim_label(false)).hint(format!("{}%  ›", strength())).sep(),
        MItem::new(dim_label(true)).hint(format!("{}%  ›", start_strength())),
        MItem::new(t!("Назад", "Back", ja: "戻る", pt: "Voltar", zh: "返回", tw: "返回", uk: "Назад", es: "Atrás", fr: "Retour", de: "Zurück", tr: "Geri", ar: "رجوع", pl: "Wstecz")).sep(),
    ];
    fly::menu(cx, Some((std::ptr::null_mut(), "\u{E7B3}", label().into(), String::new())), items, move |i| {
        match i {
            0 => { toggle(); menu(cx); }
            1 | 2 => strength_menu(cx, i == 2),
            3 => unsafe { crate::launch::start_menu(cx); },
            _ => {}
        }
    });
}

fn strength_menu(cx: i32, start: bool) {
    let current = if start { start_strength() } else { strength() };
    let mut levels = vec![0, 15, 25, 35, 45, 55, 65, 75, 85, 100, current];
    levels.sort_unstable();
    levels.dedup();
    let mut items: Vec<_> = levels.iter().map(|&n| MItem::new(format!("{n}%")).on(n == current)).collect();
    items.push(MItem::new(t!("Назад", "Back")).sep());
    fly::menu(cx, Some((std::ptr::null_mut(), "\u{E7B3}", dim_label(start).into(), String::new())), items, move |i| {
        if let Some(&value) = levels.get(i) {
            let (cache, key) = if start { (&preferences().start_strength, "FocusStartStrength") }
                else { (&preferences().strength, "FocusStrength") };
            cache.store(value, Relaxed);
            save(key, u32::from(value));
        }
        menu(cx);
    });
}
