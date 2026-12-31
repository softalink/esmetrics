//! Flags whose values tests can change at runtime.
use esm_runtime::flagutil::{AnyFlag, Flag, FlagValue};
use parking_lot::RwLock;

/// A [`Flag`] which can be [changed](FlagVar::change) after it was read.
pub struct FlagVar<T: FlagValue> {
    flag: Flag<T>,
    changed: RwLock<Option<T>>,
}

impl<T: FlagValue> FlagVar<T> {
    pub const fn new(flag: Flag<T>) -> Self {
        Self { flag, changed: RwLock::new(None) }
    }

    pub fn get(&self) -> T {
        self.changed.read().as_ref().unwrap_or_else(|| self.flag.get()).clone()
    }

    /// Sets the value until the result is dropped. For tests only.
    #[doc(hidden)]
    pub fn change(&'static self, value: T) -> Changed<T> {
        Changed { flag: self, previous: self.changed.write().replace(value) }
    }
}

/// Restores a flag on drop.
#[doc(hidden)]
pub struct Changed<T: FlagValue> {
    flag: &'static FlagVar<T>,
    previous: Option<T>,
}

impl<T: FlagValue> Drop for Changed<T> {
    fn drop(&mut self) {
        *self.flag.changed.write() = self.previous.take();
    }
}

impl<T: FlagValue> AnyFlag for FlagVar<T> {
    fn name(&self) -> &'static str {
        AnyFlag::name(&self.flag)
    }

    fn usage(&self) -> String {
        self.flag.usage()
    }

    fn is_bool(&self) -> bool {
        self.flag.is_bool()
    }

    fn set(&self, s: &str) -> Result<(), String> {
        self.flag.set(s)
    }

    fn is_set(&self) -> bool {
        self.flag.is_set()
    }

    fn value_string(&self) -> String {
        self.flag.value_string()
    }

    fn type_name(&self) -> &'static str {
        self.flag.type_name()
    }

    fn default_note(&self) -> String {
        self.flag.default_note()
    }
}

/// Like [`esm_runtime::flag!`], but declares a [`FlagVar`].
macro_rules! flag_var {
    ($vis:vis $ident:ident: $ty:ty, $name:expr, $default:expr, $desc:expr $(, hint = $hint:expr)? $(,)?) => {
        $vis static $ident: $crate::flags::FlagVar<$ty> = $crate::flags::FlagVar::new(
            esm_runtime::flagutil::Flag::new($name, || $default, $desc)$(.with_default_hint($hint))?
        );
        esm_runtime::inventory::submit! { esm_runtime::flagutil::Registration(&$ident) }
    };
}

pub(crate) use flag_var;
