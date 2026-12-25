//! 界面语言：中文和英文两套文字。
//!
//! 每句话的中文和英文写在一起，用到的地方按当前语言挑一个：
//!
//! ```
//! use pricelapse_core::i18n::*;
//! let label = pick("播放", "Play");
//! let message = tr!("已平仓 {}", "Closed #{}", 3);
//! # let _ = (label, message);
//! ```
//!
//! 当前语言是按线程记的：界面和命令都在主线程上跑，设一次就都生效；
//! 测试各跑各的线程，互不影响。别的线程（例如本地接口的监听线程）没有单独设过时，
//! 用 [`set_default_language`] 设的那个。

use std::cell::Cell;
use std::fmt;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    Zh,
    En,
}

impl Language {
    /// 命令和存盘文件里的写法。
    pub fn key(self) -> &'static str {
        match self {
            Language::Zh => "zh",
            Language::En => "en",
        }
    }

    /// 认 `zh`、`en`，以及常见的几种写法（`zh-CN`、`english`、`中文` 等）。
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_lowercase();
        if text.starts_with("zh") || text.starts_with("cn") || text.contains("中") || text == "chinese" {
            Some(Language::Zh)
        } else if text.starts_with("en") {
            Some(Language::En)
        } else {
            None
        }
    }
}

static DEFAULT_LANGUAGE: AtomicU8 = AtomicU8::new(0);

thread_local! {
    static CURRENT: Cell<Option<Language>> = const { Cell::new(None) };
}

fn from_code(code: u8) -> Language {
    if code == 1 { Language::En } else { Language::Zh }
}

/// 当前线程用哪种语言。
pub fn language() -> Language {
    CURRENT
        .with(Cell::get)
        .unwrap_or_else(|| from_code(DEFAULT_LANGUAGE.load(Ordering::Relaxed)))
}

/// 设当前线程的语言。
pub fn set_language(language: Language) {
    CURRENT.with(|current| current.set(Some(language)));
}

/// 设没有单独设过语言的线程用哪种语言。
pub fn set_default_language(language: Language) {
    DEFAULT_LANGUAGE.store(language as u8, Ordering::Relaxed);
}

/// 按当前语言从中文和英文里挑一个。
pub fn pick(zh: &'static str, en: &'static str) -> &'static str {
    match language() {
        Language::Zh => zh,
        Language::En => en,
    }
}

/// 一句话的中英两种写法。可以放进常量表里，用的时候再按当前语言取。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Text {
    pub zh: &'static str,
    pub en: &'static str,
}

impl Text {
    pub fn get(self) -> &'static str {
        pick(self.zh, self.en)
    }
}

impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.get())
    }
}

/// 写常量表时用：`text("周期", "Period")`。
pub const fn text(zh: &'static str, en: &'static str) -> Text {
    Text { zh, en }
}

/// 带参数的一句话：两种语言各写一个模板，参数共用。只有当前语言的那个模板会被求值。
#[macro_export]
macro_rules! tr {
    ($zh:literal, $en:literal $(, $($arg:tt)*)?) => {
        match $crate::i18n::language() {
            $crate::i18n::Language::Zh => format!($zh $(, $($arg)*)?),
            $crate::i18n::Language::En => format!($en $(, $($arg)*)?),
        }
    };
}

pub use crate::tr;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_language_is_chinese_until_someone_changes_it() {
        assert_eq!(pick("播放", "Play"), "播放");
        set_language(Language::En);
        assert_eq!(language(), Language::En);
        assert_eq!(pick("播放", "Play"), "Play");
        assert_eq!(text("周期", "Period").get(), "Period");
        assert_eq!(text("周期", "Period").to_string(), "Period");
        set_language(Language::Zh);
        assert_eq!(pick("播放", "Play"), "播放");
    }

    #[test]
    fn templates_share_their_arguments() {
        let id = 7;
        let profit = 12.345;
        assert_eq!(
            tr!("已平仓 {id}，盈亏 {:+.2}", "Closed #{id}, profit {:+.2}", profit),
            "已平仓 7，盈亏 +12.35"
        );
        set_language(Language::En);
        assert_eq!(
            tr!("已平仓 {id}，盈亏 {:+.2}", "Closed #{id}, profit {:+.2}", profit),
            "Closed #7, profit +12.35"
        );
        assert_eq!(tr!("就绪", "Ready"), "Ready");
    }

    #[test]
    fn each_thread_keeps_its_own_language() {
        set_language(Language::En);
        let other = std::thread::spawn(language).join().unwrap();
        assert_eq!(other, Language::Zh, "a fresh thread starts from the default");
        assert_eq!(language(), Language::En);
    }

    #[test]
    fn languages_are_recognised_from_common_spellings() {
        for name in ["zh", "ZH-cn", "zh_CN", "中文", "chinese", "cn"] {
            assert_eq!(Language::parse(name), Some(Language::Zh), "{name}");
        }
        for name in ["en", "EN-us", "english", "English"] {
            assert_eq!(Language::parse(name), Some(Language::En), "{name}");
        }
        assert_eq!(Language::parse("fr"), None);
        assert_eq!(Language::Zh.key(), "zh");
        assert_eq!(Language::parse(Language::En.key()), Some(Language::En));
    }
}
