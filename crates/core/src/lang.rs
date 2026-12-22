/// UI language. Every Chinese locale uses Simplified Chinese; everything else uses English.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Zh,
    En,
}

impl Lang {
    /// `langid` is a Windows LANGID such as the result of `GetUserDefaultUILanguage`.
    pub fn from_langid(langid: u16) -> Lang {
        const LANG_CHINESE: u16 = 0x04;
        if langid & 0x3ff == LANG_CHINESE {
            Lang::Zh
        } else {
            Lang::En
        }
    }

    pub fn pick(self, zh: &'static str, en: &'static str) -> &'static str {
        match self {
            Lang::Zh => zh,
            Lang::En => en,
        }
    }
}
