//! Runtime CPU feature dispatch.

/// Reports whether the AVX2 code paths may be used. The result is cached by `std`.
///
/// BMI1/BMI2 are checked together with AVX2, since every CPU with AVX2 has them and the AVX2 paths use `tzcnt`.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub(crate) fn has_avx2() -> bool {
    is_x86_feature_detected!("avx2") && is_x86_feature_detected!("bmi1") && is_x86_feature_detected!("bmi2")
}

/// Defines `$name` as `$portable` compiled twice: for AVX2 and for the baseline CPU.
macro_rules! multiversion {
    ($(#[$meta:meta])* $vis:vis fn $name:ident($($arg:ident: $ty:ty),*) -> $ret:ty = $portable:path;) => {
        $(#[$meta])*
        $vis fn $name($($arg: $ty),*) -> $ret {
            #[cfg(target_arch = "x86_64")]
            {
                #[target_feature(enable = "avx2,bmi1,bmi2")]
                fn avx2($($arg: $ty),*) -> $ret {
                    $portable($($arg),*)
                }
                if $crate::simd::has_avx2() {
                    // SAFETY: the required CPU features have been detected.
                    return unsafe { avx2($($arg),*) };
                }
            }
            $portable($($arg),*)
        }
    };
}
pub(crate) use multiversion;
