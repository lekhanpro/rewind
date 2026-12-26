//! What the drawing does with many pixels at once. Each of these exists twice: for any processor, and for those with AVX2, where the
//! compiler turns the same loops into half the instructions. What comes out is the same.

/// Defines functions that are compiled a second time for AVX2 and choose by the processor. Inside, `WIDE` tells which of the two it is.
macro_rules! quick {
    ($($(#[$doc:meta])* $vis:vis fn $name:ident($($arg:ident: $of:ty),* $(,)?) $(-> $back:ty)? $body:block)*) => {$(
        $(#[$doc])*
        #[allow(clippy::too_many_arguments)]
        $vis fn $name($($arg: $of),*) $(-> $back)? {
            #[cfg(target_arch = "x86_64")]
            {
                #[target_feature(enable = "avx2")]
                fn wide($($arg: $of),*) $(-> $back)? {
                    #[allow(dead_code)]
                    const WIDE: bool = true;
                    $body
                }
                if std::is_x86_feature_detected!("avx2") {
                    // SAFETY: the processor has it.
                    return unsafe { wide($($arg),*) };
                }
            }
            #[allow(dead_code)]
            const WIDE: bool = false;
            $body
        }
    )*};
}
pub(crate) use quick;

/// Bytes that are mixed at once.
pub const STEP: usize = 16;

/// `k` of 256 parts `ink`, the rest what is there, rounded.
#[inline(always)]
pub fn blend(px: &mut u8, ink: u16, k: u16) {
    let v = (*px as u16)
        .wrapping_mul(256 - k)
        .wrapping_add(ink.wrapping_mul(k))
        .wrapping_add(128);
    *px = (v >> 8) as u8;
}

/// `blend` for a whole step. `WIDE` only where AVX2 is on.
#[inline(always)]
pub fn blend_step<const WIDE: bool>(px: &mut [u8; STEP], ink: &[u16; STEP], k: &[u16; STEP]) {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: SSE2 is on every such processor, AVX2 where `WIDE` says so, and all loads and stores are as long as the arrays.
    unsafe {
        use std::arch::x86_64::*;
        let to = px.as_mut_ptr().cast();
        let was = _mm_loadu_si128(to);
        if WIDE {
            #[target_feature(enable = "avx2")]
            #[inline]
            fn mixed(px: __m128i, ink: __m256i, k: __m256i) -> __m128i {
                let rest = _mm256_mullo_epi16(
                    _mm256_cvtepu8_epi16(px),
                    _mm256_sub_epi16(_mm256_set1_epi16(256), k),
                );
                let sum = _mm256_add_epi16(
                    _mm256_add_epi16(rest, _mm256_mullo_epi16(ink, k)),
                    _mm256_set1_epi16(128),
                );
                let v = _mm256_srli_epi16::<8>(sum);
                _mm_packus_epi16(_mm256_castsi256_si128(v), _mm256_extracti128_si256::<1>(v))
            }
            _mm_storeu_si128(
                to,
                mixed(
                    was,
                    _mm256_loadu_si256(ink.as_ptr().cast()),
                    _mm256_loadu_si256(k.as_ptr().cast()),
                ),
            );
        } else {
            let half = |px: __m128i, n: usize| {
                let (ink, k) = (
                    _mm_loadu_si128(ink.as_ptr().add(n).cast()),
                    _mm_loadu_si128(k.as_ptr().add(n).cast()),
                );
                let rest = _mm_mullo_epi16(px, _mm_sub_epi16(_mm_set1_epi16(256), k));
                let sum = _mm_add_epi16(
                    _mm_add_epi16(rest, _mm_mullo_epi16(ink, k)),
                    _mm_set1_epi16(128),
                );
                _mm_srli_epi16::<8>(sum)
            };
            let zero = _mm_setzero_si128();
            let (low, high) = (
                half(_mm_unpacklo_epi8(was, zero), 0),
                half(_mm_unpackhi_epi8(was, zero), 8),
            );
            _mm_storeu_si128(to, _mm_packus_epi16(low, high));
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    for i in 0..STEP {
        blend(&mut px[i], ink[i], k[i]);
    }
}

quick! {
    /// Every byte through the table of its colour.
    pub fn recolour(px: &mut [u8], table: &[[u8; 256]; 3]) {
        // The tables are straight lines, and a multiplication is faster than looking up. If rounding makes one differ, the table it is.
        let line = |t: &[u8; 256]| {
            let slope = (t[255] as i32 - t[0] as i32) * 65536 / 255;
            (slope - 260..=slope + 260).step_by(4).find_map(|a| {
                // Each value allows a range for what is added; they have to have one in common.
                let (mut low, mut high) = (i32::MIN, i32::MAX);
                for (v, &to) in t.iter().enumerate() {
                    let at = ((to as i32) << 16) - v as i32 * a;
                    (low, high) = (low.max(at), high.min(at + 65535));
                }
                (low <= high).then_some((a, low))
            })
        };
        if let [Some(r), Some(g), Some(b)] = [line(&table[0]), line(&table[1]), line(&table[2])] {
            let of: [(i32, i32); 24] = std::array::from_fn(|i| [r, g, b][i % 3]);
            let (all, rest) = px.as_chunks_mut::<24>();
            for px in all {
                for i in 0..24 {
                    px[i] = ((px[i] as i32 * of[i].0 + of[i].1) >> 16) as u8;
                }
            }
            for (i, v) in rest.iter_mut().enumerate() {
                *v = table[i % 3][*v as usize];
            }
            return;
        }
        for px in px.as_chunks_mut::<3>().0 {
            *px = [table[0][px[0] as usize], table[1][px[1] as usize], table[2][px[2] as usize]];
        }
    }
}

/// A number for some bytes, one row after the other. Different bytes give different numbers, as good as always.
#[derive(Clone)]
pub struct Sum([u64; 8]);

impl Sum {
    pub fn new() -> Self {
        Self([1, 2, 3, 4, 5, 6, 7, 8])
    }

    pub fn add(&mut self, row: &[u8]) {
        let mix = |h: u64, v: u64| (h ^ v).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(29);
        let (all, rest) = row.as_chunks::<64>();
        let mut h = self.0;
        for c in all {
            for (h, v) in h.iter_mut().zip(c.as_chunks::<8>().0) {
                *h = mix(*h, u64::from_le_bytes(*v));
            }
        }
        for (i, v) in rest.iter().enumerate() {
            h[i % 8] = mix(h[i % 8], *v as u64);
        }
        self.0 = h;
    }

    /// Never 0.
    pub fn done(&self) -> u64 {
        self.0.iter().fold(0, |a: u64, h| {
            (a ^ h).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(31)
        }) | 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_quick_way_is_the_exact_one() {
        for n in 0..200u32 {
            let (to, k) = ([n as u8, 255 - n as u8, 77], n as f32 / 199.0);
            let table: [[u8; 256]; 3] = std::array::from_fn(|c| {
                std::array::from_fn(|v| crate::touch::mix([v as u8; 3], to, k)[c])
            });
            let px: Vec<u8> = (0..256 * 3 + 7 * 3).map(|i| (i / 3) as u8).collect();
            let mut got = px.clone();
            recolour(&mut got, &table);
            assert!(
                got.iter()
                    .enumerate()
                    .all(|(i, v)| *v == table[i % 3][px[i] as usize]),
                "{n}"
            );
        }
        for (v, ink, k) in (0..=255).flat_map(|v| (0..=256).map(move |k| (v, 255 - v, k))) {
            let mut px = v as u8;
            blend(&mut px, ink as u16, k as u16);
            assert_eq!(px as i32, v + (((ink - v) * k + 128) >> 8));
            let mut steps = [[v as u8; STEP]; 2];
            blend_step::<false>(&mut steps[0], &[ink as u16; STEP], &[k as u16; STEP]);
            #[cfg(target_arch = "x86_64")]
            if std::is_x86_feature_detected!("avx2") {
                #[target_feature(enable = "avx2")]
                fn wide(px: &mut [u8; STEP], ink: u16, k: u16) {
                    blend_step::<true>(px, &[ink; STEP], &[k; STEP]);
                }
                // SAFETY: just asked for.
                unsafe { wide(&mut steps[1], ink as u16, k as u16) };
                assert_eq!(steps[1], [px; STEP]);
            }
            assert_eq!(steps[0], [px; STEP]);
        }
    }

    #[test]
    fn a_changed_byte_changes_the_sum() {
        let mut row = vec![0u8; 600];
        let of = |row: &[u8]| {
            let mut s = Sum::new();
            s.add(row);
            s.done()
        };
        let first = of(&row);
        for i in 0..600 {
            row[i] = 128;
            assert_ne!(of(&row), first);
            row[i] = 0;
        }
    }
}
