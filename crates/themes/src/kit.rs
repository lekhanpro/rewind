//! Small helpers the themes share.

/// Unpacks an asset made with raw deflate, such as Python's `zlib.compressobj(9, zlib.DEFLATED, -15)`.
pub fn unpack(data: &[u8]) -> Vec<u8> {
    miniz_oxide::inflate::decompress_to_vec(data).unwrap_or_default()
}

pub fn mix(a: f32, b: f32, k: f32) -> f32 {
    a + (b - a) * k
}

pub fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let k = ((x - a) / (b - a)).clamp(0.0, 1.0);
    k * k * (3.0 - 2.0 * k)
}

pub fn hex(c: u32) -> [u8; 3] {
    [(c >> 16) as u8, (c >> 8) as u8, c as u8]
}

/// Writes `Theme::draw` for a `Port` with a method `picture`, which is compiled twice: for any processor, and for those with AVX2, where the
/// same arithmetic takes far fewer instructions. The plates are the same to the last bit; nothing may use `mul_add` there.
macro_rules! draw_quickly {
    () => {
        fn draw(&mut self, dark: bool, t: f64, plate: &mut Plate) {
            #[cfg(target_arch = "x86_64")]
            {
                #[target_feature(enable = "avx2")]
                fn wide(port: &mut Port, dark: bool, t: f64, plate: &mut Plate) {
                    port.picture(dark, t, plate);
                }
                if std::is_x86_feature_detected!("avx2") {
                    // SAFETY: the processor has it.
                    return unsafe { wide(self, dark, t, plate) };
                }
            }
            self.picture(dark, t, plate);
        }
    };
}
pub(crate) use draw_quickly;

/// Four numbers that are worked on at once, such as the channels of a colour. The same as one by one, to the last bit.
#[derive(Clone, Copy)]
pub struct Four(Of);

#[cfg(target_arch = "x86_64")]
type Of = std::arch::x86_64::__m128;
#[cfg(not(target_arch = "x86_64"))]
type Of = [f32; 4];

macro_rules! four {
    ($($name:ident $quick:ident $slow:expr;)*) => {$(
        #[inline(always)]
        pub fn $name(self, o: Four) -> Four {
            #[cfg(target_arch = "x86_64")]
            // SAFETY: every such processor has SSE.
            return Four(unsafe { std::arch::x86_64::$quick(self.0, o.0) });
            #[cfg(not(target_arch = "x86_64"))]
            {
                let slow: fn(f32, f32) -> f32 = $slow;
                Four(std::array::from_fn(|i| slow(self.0[i], o.0[i])))
            }
        }
    )*};
}

#[allow(clippy::should_implement_trait)]
impl Four {
    four! {
        add _mm_add_ps |a, b| a + b;
        sub _mm_sub_ps |a, b| a - b;
        mul _mm_mul_ps |a, b| a * b;
        max _mm_max_ps |a, b| if a > b { a } else { b };
        min _mm_min_ps |a, b| if a < b { a } else { b };
    }

    #[inline(always)]
    pub fn new(v: &[f32; 4]) -> Four {
        #[cfg(target_arch = "x86_64")]
        // SAFETY: the array has as many.
        return Four(unsafe { std::arch::x86_64::_mm_loadu_ps(v.as_ptr()) });
        #[cfg(not(target_arch = "x86_64"))]
        Four(*v)
    }

    #[inline(always)]
    pub fn all(v: f32) -> Four {
        #[cfg(target_arch = "x86_64")]
        // SAFETY: every such processor has SSE.
        return Four(unsafe { std::arch::x86_64::_mm_set1_ps(v) });
        #[cfg(not(target_arch = "x86_64"))]
        Four([v; 4])
    }

    #[inline(always)]
    pub fn get(self) -> [f32; 4] {
        #[cfg(target_arch = "x86_64")]
        // SAFETY: both are four numbers.
        return unsafe { std::mem::transmute::<Of, [f32; 4]>(self.0) };
        #[cfg(not(target_arch = "x86_64"))]
        self.0
    }

    /// So much of each of four.
    #[inline(always)]
    pub fn sum(of: [&[f32; 4]; 4], w: [f32; 4]) -> Four {
        let part = |i: usize| Four::new(of[i]).mul(Four::all(w[i]));
        part(0).add(part(1)).add(part(2)).add(part(3))
    }
}

/// Eight numbers that are worked on at once, the same as one by one to the last bit. `WIDE` says that the function around it is compiled for
/// AVX2; without that it is slow, but right.
#[derive(Clone, Copy)]
#[repr(align(32))]
pub struct Eight<const WIDE: bool>(pub [f32; 8]);

/// The same with whole numbers.
#[derive(Clone, Copy)]
#[repr(align(32))]
pub struct Whole<const WIDE: bool>(pub [i32; 8]);

macro_rules! eight {
    ($($(#[$doc:meta])* $name:ident($($arg:ident),*) $quick:expr, $slow:expr;)*) => {$(
        $(#[$doc])*
        #[inline(always)]
        pub fn $name(self $(, $arg: Self)*) -> Self {
            #[cfg(target_arch = "x86_64")]
            if WIDE {
                use std::arch::x86_64::*;
                // SAFETY: `WIDE` promises AVX2, and both types are 32 bytes of numbers.
                return unsafe { std::mem::transmute::<__m256, Self>($quick(self.wide() $(, $arg.wide())*)) };
            }
            Self(std::array::from_fn(|i| $slow(self.0[i] $(, $arg.0[i])*)))
        }
    )*};
}

fn choose(yes: bool) -> f32 {
    f32::from_bits(if yes { u32::MAX } else { 0 })
}

#[allow(clippy::should_implement_trait)]
impl<const WIDE: bool> Eight<WIDE> {
    eight! {
        add(o) _mm256_add_ps, |a: f32, b: f32| a + b;
        sub(o) _mm256_sub_ps, |a: f32, b: f32| a - b;
        mul(o) _mm256_mul_ps, |a: f32, b: f32| a * b;
        div(o) _mm256_div_ps, |a: f32, b: f32| a / b;
        max(o) _mm256_max_ps, |a: f32, b: f32| if a > b { a } else { b };
        min(o) _mm256_min_ps, |a: f32, b: f32| if a < b { a } else { b };
        /// Where this is less than the other, for `pick`.
        less(o) |a, b| _mm256_cmp_ps::<_CMP_LT_OQ>(a, b), |a: f32, b: f32| choose(a < b);
        /// Where `self`, made by `less` or a mask, says so the first, elsewhere the second.
        pick(yes, no) |on, a, b| _mm256_blendv_ps(b, a, on), |on: f32, a: f32, b: f32| if on.to_bits() >> 31 == 1 { a } else { b };
        sqrt() _mm256_sqrt_ps, f32::sqrt;
        abs() |a| _mm256_andnot_ps(_mm256_set1_ps(-0.0), a), f32::abs;
    }

    #[cfg(target_arch = "x86_64")]
    #[inline(always)]
    fn wide(self) -> std::arch::x86_64::__m256 {
        // SAFETY: both are 32 bytes of numbers.
        unsafe { std::mem::transmute(self) }
    }

    #[inline(always)]
    pub fn all(v: f32) -> Self {
        Self([v; 8])
    }

    /// A mask for `pick`.
    pub fn mask(on: [bool; 8]) -> Self {
        Self(on.map(choose))
    }

    #[inline(always)]
    pub fn clamp(self, a: f32, b: f32) -> Self {
        self.max(Self::all(a)).min(Self::all(b))
    }

    /// Cut towards zero.
    #[inline(always)]
    pub fn cut(self) -> Whole<WIDE> {
        #[cfg(target_arch = "x86_64")]
        if WIDE {
            use std::arch::x86_64::*;
            // SAFETY: as above.
            return unsafe {
                std::mem::transmute::<__m256i, Whole<WIDE>>(_mm256_cvttps_epi32(self.wide()))
            };
        }
        Whole(self.0.map(|v| v as i32))
    }

    /// `list[at]`. Every place has to be in the list, which is looked at only in tests.
    #[inline(always)]
    pub fn from(list: &[f32], at: Whole<WIDE>) -> Self {
        debug_assert!(at.0.iter().all(|&i| (i as usize) < list.len()));
        #[cfg(target_arch = "x86_64")]
        if WIDE {
            use std::arch::x86_64::*;
            assert!(!list.is_empty());
            // SAFETY: as above, and no place is beyond the list after the smaller of the two is taken.
            return unsafe {
                let at = _mm256_min_epu32(at.wide(), _mm256_set1_epi32(list.len() as i32 - 1));
                std::mem::transmute::<__m256, Self>(_mm256_i32gather_ps::<4>(list.as_ptr(), at))
            };
        }
        Self(at.0.map(|i| list[i as usize]))
    }
}

#[allow(clippy::should_implement_trait)]
impl<const WIDE: bool> Whole<WIDE> {
    #[cfg(target_arch = "x86_64")]
    #[inline(always)]
    fn wide(self) -> std::arch::x86_64::__m256i {
        // SAFETY: both are 32 bytes of numbers.
        unsafe { std::mem::transmute(self) }
    }

    #[inline(always)]
    pub fn all(v: i32) -> Self {
        Self([v; 8])
    }

    #[inline(always)]
    pub fn number(self) -> Eight<WIDE> {
        #[cfg(target_arch = "x86_64")]
        if WIDE {
            use std::arch::x86_64::*;
            // SAFETY: as above.
            return unsafe {
                std::mem::transmute::<__m256, Eight<WIDE>>(_mm256_cvtepi32_ps(self.wide()))
            };
        }
        Eight(self.0.map(|v| v as f32))
    }

    #[inline(always)]
    pub fn add(self, o: Self) -> Self {
        #[cfg(target_arch = "x86_64")]
        if WIDE {
            use std::arch::x86_64::*;
            // SAFETY: as above.
            return unsafe {
                std::mem::transmute::<__m256i, Self>(_mm256_add_epi32(self.wide(), o.wide()))
            };
        }
        Self(std::array::from_fn(|i| self.0[i] + o.0[i]))
    }

    #[inline(always)]
    pub fn times(self, o: i32) -> Self {
        #[cfg(target_arch = "x86_64")]
        if WIDE {
            use std::arch::x86_64::*;
            // SAFETY: as above.
            return unsafe {
                std::mem::transmute::<__m256i, Self>(_mm256_mullo_epi32(
                    self.wide(),
                    _mm256_set1_epi32(o),
                ))
            };
        }
        Self(self.0.map(|v| v * o))
    }

    #[inline(always)]
    pub fn min(self, o: i32) -> Self {
        #[cfg(target_arch = "x86_64")]
        if WIDE {
            use std::arch::x86_64::*;
            // SAFETY: as above.
            return unsafe {
                std::mem::transmute::<__m256i, Self>(_mm256_min_epi32(
                    self.wide(),
                    _mm256_set1_epi32(o),
                ))
            };
        }
        Self(self.0.map(|v| v.min(o)))
    }
}

/// Calls a function with `WIDE` as its last constant, compiled for AVX2 where the processor has it.
macro_rules! widely {
    ($of:ty, $name:ident => $go:ident($($arg:ident: $t:ty),*)) => {
        fn $name(&mut self, $($arg: $t),*) {
            #[cfg(target_arch = "x86_64")]
            {
                #[target_feature(enable = "avx2")]
                fn wide(it: &mut $of, $($arg: $t),*) {
                    it.$go::<true>($($arg),*);
                }
                if std::is_x86_feature_detected!("avx2") {
                    // SAFETY: the processor has it.
                    return unsafe { wide(self, $($arg),*) };
                }
            }
            self.$go::<false>($($arg),*);
        }
    };
}
pub(crate) use widely;

/// Cuts towards zero, for values that fit. A cast also looks after those that do not, which takes three times as long.
#[inline(always)]
pub fn cut(v: f64) -> i32 {
    debug_assert!(v.abs() < 2_147_483_648.0);
    #[cfg(target_arch = "x86_64")]
    // SAFETY: every such processor has SSE2.
    return unsafe {
        use std::arch::x86_64::*;
        _mm_cvttsd_si32(_mm_set_sd(v))
    };
    #[cfg(not(target_arch = "x86_64"))]
    return v as i32;
}

/// Two numbers that are worked on at once, the same as one by one to the last bit.
#[derive(Clone, Copy)]
pub struct Pair(Two);

#[cfg(target_arch = "x86_64")]
type Two = std::arch::x86_64::__m128d;
#[cfg(not(target_arch = "x86_64"))]
type Two = [f64; 2];

macro_rules! pair {
    ($($name:ident $quick:ident $slow:expr;)*) => {$(
        #[inline(always)]
        pub fn $name(self, o: Pair) -> Pair {
            #[cfg(target_arch = "x86_64")]
            // SAFETY: every such processor has SSE2.
            return Pair(unsafe { std::arch::x86_64::$quick(self.0, o.0) });
            #[cfg(not(target_arch = "x86_64"))]
            {
                let slow: fn(f64, f64) -> f64 = $slow;
                Pair(std::array::from_fn(|i| slow(self.0[i], o.0[i])))
            }
        }
    )*};
}

#[allow(clippy::should_implement_trait)]
impl Pair {
    pair! {
        add _mm_add_pd |a, b| a + b;
        mul _mm_mul_pd |a, b| a * b;
        sub _mm_sub_pd |a, b| a - b;
        max _mm_max_pd |a, b| if a > b { a } else { b };
    }

    #[inline(always)]
    pub fn new(a: f64, b: f64) -> Pair {
        #[cfg(target_arch = "x86_64")]
        // SAFETY: every such processor has SSE2.
        return Pair(unsafe { std::arch::x86_64::_mm_setr_pd(a, b) });
        #[cfg(not(target_arch = "x86_64"))]
        Pair([a, b])
    }

    #[inline(always)]
    pub fn get(self) -> [f64; 2] {
        #[cfg(target_arch = "x86_64")]
        // SAFETY: both are two numbers.
        return unsafe { std::mem::transmute::<Two, [f64; 2]>(self.0) };
        #[cfg(not(target_arch = "x86_64"))]
        self.0
    }

    /// The first of the two, and the second, each twice.
    #[inline(always)]
    pub fn apart(self) -> (Pair, Pair) {
        #[cfg(target_arch = "x86_64")]
        // SAFETY: every such processor has SSE2.
        return unsafe {
            use std::arch::x86_64::*;
            (
                Pair(_mm_unpacklo_pd(self.0, self.0)),
                Pair(_mm_unpackhi_pd(self.0, self.0)),
            )
        };
        #[cfg(not(target_arch = "x86_64"))]
        (Pair([self.0[0]; 2]), Pair([self.0[1]; 2]))
    }
}
