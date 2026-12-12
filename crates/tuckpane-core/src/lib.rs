//! Pure-Rust core domain models, persistence, portable documents, localization,
//! free-grid/spring math, window/dock layout math, and productivity engines for TuckPane.

#[inline]
pub(crate) fn fin_clamp(v: f64, lo: f64, hi: f64, def: f64) -> f64 {
    if v.is_finite() && lo.is_finite() && hi.is_finite() {
        let (a, b) = if lo <= hi { (lo, hi) } else { (hi, lo) };
        v.clamp(a, b)
    } else {
        def
    }
}
#[inline]
pub(crate) fn fin_clamp32(v: f32, lo: f32, hi: f32, def: f32) -> f32 {
    if v.is_finite() && lo.is_finite() && hi.is_finite() {
        let (a, b) = if lo <= hi { (lo, hi) } else { (hi, lo) };
        v.clamp(a, b)
    } else {
        def
    }
}
#[inline]
pub(crate) fn fin_min(v: f64, min: f64, def: f64) -> f64 {
    if v.is_finite() { v.max(min) } else { def }
}
#[inline]
pub(crate) fn fin_pos(v: f64, def: f64) -> f64 {
    if v.is_finite() && v > 0.0 { v } else { def }
}
#[inline]
pub(crate) fn fin_ge(v: f64, lo: f64, def: f64) -> f64 {
    if v.is_finite() && v >= lo { v } else { def }
}
macro_rules! pascal_struct {
    (
        $(#[derive($($extra:ident),*)])?
        pub struct $name:ident {
            $( $(#[$fmeta:meta])* $field:ident : $ty:ty = $def:expr ),* $(,)?
        }
    ) => {
        #[derive(Debug, Clone, PartialEq $(, $($extra),*)?, serde::Serialize, serde::Deserialize)]
        #[serde(rename_all = "PascalCase", default)]
        pub struct $name { $( $(#[$fmeta])* pub $field: $ty, )* }
        impl Default for $name {
            fn default() -> Self { Self { $( $field: $def, )* } }
        }
    };
}
macro_rules! pub_structs {
    ($( $(#[$m:meta])* $svis:vis struct $name:ident $(<$($g:ident),*>)? { $( $(#[$fm:meta])* $vis:vis $f:ident : $t:ty ),* $(,)? } )*) => {
        $( $(#[$m])* $svis struct $name $(<$($g),*>)? { $( $(#[$fm])* $vis $f: $t, )* } )*
    };
}
macro_rules! thiserror_enum {
    (pub enum $name:ident { $( $msg:literal => $var:ident $( ($($t:tt)*) )? $( { $($f:tt)* } )? ),* $(,)? }) => {
        #[derive(Debug, thiserror::Error)]
        pub enum $name { $( #[error($msg)] $var $( ($($t)*) )? $( { $($f)* } )?, )* }
    };
}
macro_rules! getters {
    () => {};
    ($v:vis const fn $n:ident(&$s:ident $(, $a:ident : $at:ty)*) -> $r:ty = $e:expr; $($rest:tt)*) => {
        $v const fn $n(&$s $(, $a: $at)*) -> $r { $e }
        getters!($($rest)*);
    };
    ($v:vis const fn $n:ident($($a:ident : $at:ty),*) -> $r:ty = $e:expr; $($rest:tt)*) => {
        $v const fn $n($($a: $at),*) -> $r { $e }
        getters!($($rest)*);
    };
    ($v:vis const fn $n:ident($s:ident $(, $a:ident : $at:ty)*) -> $r:ty = $e:expr; $($rest:tt)*) => {
        $v const fn $n($s $(, $a: $at)*) -> $r { $e }
        getters!($($rest)*);
    };
    ($v:vis fn $n:ident(&$s:ident $(, $a:ident : $at:ty)*) $(-> $r:ty)? = $e:expr; $($rest:tt)*) => {
        $v fn $n(&$s $(, $a: $at)*) $(-> $r)? { $e }
        getters!($($rest)*);
    };
    ($v:vis fn $n:ident($($a:ident : $at:ty),*) $(-> $r:ty)? = $e:expr; $($rest:tt)*) => {
        $v fn $n($($a: $at),*) $(-> $r)? { $e }
        getters!($($rest)*);
    };
    ($v:vis fn $n:ident($s:ident $(, $a:ident : $at:ty)*) $(-> $r:ty)? = $e:expr; $($rest:tt)*) => {
        $v fn $n($s $(, $a: $at)*) $(-> $r)? { $e }
        getters!($($rest)*);
    };
}
macro_rules! bitflags_u8 {
    ($name:ident { $($c:ident = $v:expr),* $(,)? }) => {
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
        pub struct $name(u8);
        impl $name {
            $( pub const $c: Self = Self($v); )*
            pub const fn bits(self) -> u8 { self.0 }
            pub const fn is_empty(self) -> bool { self.0 == 0 }
            pub const fn contains(self, flag: Self) -> bool { (self.0 & flag.0) == flag.0 && flag.0 != 0 }
            pub const fn union(self, other: Self) -> Self { Self(self.0 | other.0) }
        }
        impl std::ops::BitOr for $name {
            type Output = Self;
            fn bitor(self, rhs: Self) -> Self { Self(self.0 | rhs.0) }
        }
        impl std::ops::BitOrAssign for $name {
            fn bitor_assign(&mut self, rhs: Self) { self.0 |= rhs.0; }
        }
    };
}
pub mod documents;
pub mod engine;
pub mod grid;
pub mod i18n;
pub mod layout;
pub mod models;
