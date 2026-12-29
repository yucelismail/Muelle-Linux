//! The names of the rows. They are those of `apps/dock/src/strings`, without
//! the marks for the keys of Windows.

use muelle_config::Language;

use super::MenuAction;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Strings {
    pub open: &'static str,
    pub new_window: &'static str,
    pub keep: &'static str,
    pub forget: &'static str,
    pub quit: &'static str,
    pub ungroup: &'static str,
    pub right_to_left: bool,
}

impl Strings {
    /// In the language of the settings, or the first one of the session that
    /// there is.
    pub fn new(language: Language, session: &[String]) -> Self {
        let chosen = match language {
            Language::Auto => {
                let known = session.iter().find_map(|tag| by_tag(tag));
                return known.unwrap_or(EN);
            }
            Language::Es => "es",
            Language::En => "en",
            Language::Fr => "fr",
            Language::De => "de",
            Language::Zh => "zh",
            Language::ZhTw => "zh_TW",
            Language::Hi => "hi",
            Language::Ar => "ar",
            Language::Bn => "bn",
            Language::Pt => "pt",
            Language::Ru => "ru",
            Language::Ko => "ko",
            Language::Fa => "fa",
            Language::Tr => "tr",
            Language::It => "it",
        };
        by_tag(chosen).unwrap_or(EN)
    }

    #[cfg(test)]
    pub fn of(tag: &str) -> Self {
        by_tag(tag).unwrap_or(EN)
    }

    pub fn of_action<'a>(&self, action: &'a MenuAction) -> &'a str {
        match action {
            MenuAction::Window { title: name, .. } | MenuAction::Member { name, .. } => name,
            MenuAction::Open => self.open,
            MenuAction::NewWindow => self.new_window,
            MenuAction::Keep { .. } => self.keep,
            MenuAction::Forget => self.forget,
            MenuAction::Quit => self.quit,
            MenuAction::Ungroup => self.ungroup,
        }
    }

    pub const fn all(&self) -> [&'static str; 6] {
        [
            self.open,
            self.new_window,
            self.keep,
            self.forget,
            self.quit,
            self.ungroup,
        ]
    }
}

/// For a tag of a locale, such as `pt_BR`.
fn by_tag(tag: &str) -> Option<Strings> {
    let tag = tag.split(['.', '@']).next()?;
    let (language, country) = tag.split_once('_').unwrap_or((tag, ""));
    Some(match language {
        "en" | "C" | "POSIX" => EN,
        "ar" => AR,
        "bn" => BN,
        "de" => DE,
        "es" => ES,
        "fa" => FA,
        "fr" => FR,
        "hi" => HI,
        "it" => IT,
        "ko" => KO,
        "pt" => PT,
        "ru" => RU,
        "tr" => TR,
        "zh" if matches!(country, "TW" | "HK" | "MO") => ZH_TW,
        "zh" => ZH,
        _ => return None,
    })
}

const EN: Strings = Strings {
    open: "Open",
    new_window: "New Window",
    keep: "Keep in Dock",
    forget: "Remove from Dock",
    quit: "Quit",
    ungroup: "Ungroup",
    right_to_left: false,
};

const AR: Strings = Strings {
    open: "فتح",
    new_window: "نافذة جديدة",
    keep: "إبقاء في Dock",
    forget: "إزالة من Dock",
    quit: "إنهاء",
    ungroup: "فك التجميع",
    right_to_left: true,
};

const BN: Strings = Strings {
    open: "খুলুন",
    new_window: "নতুন উইন্ডো",
    keep: "ডকে রাখুন",
    forget: "ডক থেকে সরান",
    quit: "প্রস্থান",
    ungroup: "গ্রুপ ভাঙুন",
    right_to_left: false,
};

const DE: Strings = Strings {
    open: "Öffnen",
    new_window: "Neues Fenster",
    keep: "Im Dock behalten",
    forget: "Aus dem Dock entfernen",
    quit: "Beenden",
    ungroup: "Gruppe auflösen",
    right_to_left: false,
};

const ES: Strings = Strings {
    open: "Abrir",
    new_window: "Nueva ventana",
    keep: "Mantener en el Dock",
    forget: "Quitar del Dock",
    quit: "Salir",
    ungroup: "Desagrupar",
    right_to_left: false,
};

const FA: Strings = Strings {
    open: "باز کردن",
    new_window: "پنجرهٔ جدید",
    keep: "نگه‌داشتن در داک",
    forget: "حذف از داک",
    quit: "خروج",
    ungroup: "لغو گروه‌بندی",
    right_to_left: true,
};

const FR: Strings = Strings {
    open: "Ouvrir",
    new_window: "Nouvelle fenêtre",
    keep: "Garder dans le Dock",
    forget: "Retirer du Dock",
    quit: "Quitter",
    ungroup: "Dégrouper",
    right_to_left: false,
};

const HI: Strings = Strings {
    open: "खोलें",
    new_window: "नई विंडो",
    keep: "डॉक में रखें",
    forget: "डॉक से हटाएँ",
    quit: "बाहर निकलें",
    ungroup: "समूह हटाएँ",
    right_to_left: false,
};

const IT: Strings = Strings {
    open: "Apri",
    new_window: "Nuova finestra",
    keep: "Mantieni nel Dock",
    forget: "Rimuovi dal Dock",
    quit: "Esci",
    ungroup: "Separa gruppo",
    right_to_left: false,
};

const KO: Strings = Strings {
    open: "열기",
    new_window: "새 창",
    keep: "독에 고정",
    forget: "독에서 제거",
    quit: "종료",
    ungroup: "그룹 해제",
    right_to_left: false,
};

const PT: Strings = Strings {
    open: "Abrir",
    new_window: "Nova janela",
    keep: "Manter no Dock",
    forget: "Remover do Dock",
    quit: "Sair",
    ungroup: "Desagrupar",
    right_to_left: false,
};

const RU: Strings = Strings {
    open: "Открыть",
    new_window: "Новое окно",
    keep: "Оставить в Dock",
    forget: "Убрать из Dock",
    quit: "Выйти",
    ungroup: "Разгруппировать",
    right_to_left: false,
};

const TR: Strings = Strings {
    open: "Aç",
    new_window: "Yeni Pencere",
    keep: "Dock’ta Tut",
    forget: "Dock’tan Kaldır",
    quit: "Çık",
    ungroup: "Grubu Çöz",
    right_to_left: false,
};

const ZH: Strings = Strings {
    open: "打开",
    new_window: "新建窗口",
    keep: "保留在程序坞中",
    forget: "从程序坞中移除",
    quit: "退出",
    ungroup: "取消分组",
    right_to_left: false,
};

const ZH_TW: Strings = Strings {
    open: "開啟",
    new_window: "新建視窗",
    keep: "保留在程式塢中",
    forget: "從程式塢中移除",
    quit: "退出",
    ungroup: "取消分組",
    right_to_left: false,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn session(tags: &[&str]) -> Strings {
        let tags: Vec<String> = tags.iter().map(|&tag| tag.to_owned()).collect();
        Strings::new(Language::Auto, &tags)
    }

    #[test]
    fn the_settings_win_over_the_session() {
        assert_eq!(Strings::new(Language::Tr, &["de".to_owned()]), TR);
        assert_eq!(Strings::new(Language::ZhTw, &[]), ZH_TW);
        assert_eq!(Strings::new(Language::It, &[]), IT);
        assert_eq!(session(&["de_DE", "de"]), DE);
    }

    #[test]
    fn the_first_known_language_of_the_session_is_used() {
        assert_eq!(session(&["cy_GB", "cy", "fr"]), FR);
        assert_eq!(session(&["pt_BR"]), PT);
        assert_eq!(session(&["it_CH"]), IT);
        assert_eq!((session(&["zh_CN"]), session(&["zh_HK"])), (ZH, ZH_TW));
        assert_eq!((session(&[]), session(&["cy"])), (EN, EN));
    }

    #[test]
    fn no_name_has_marks_for_keys() {
        for strings in [
            AR, BN, DE, EN, ES, FA, FR, HI, IT, KO, PT, RU, TR, ZH, ZH_TW,
        ] {
            for name in strings.all() {
                assert!(!name.is_empty() && !name.contains(['&', '(']), "{name}");
            }
        }
    }
}
