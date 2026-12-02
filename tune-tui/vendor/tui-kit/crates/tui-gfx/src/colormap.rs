//! Color maps for heat maps and surfaces: polynomial fits of Turbo
//! (Google) and of matplotlib's Inferno and Viridis (Matt Zucker's), plus a
//! diverging blue–white–red for correlations.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Map {
    #[default]
    Turbo,
    Inferno,
    Viridis,
    Gray,
}

impl Map {
    pub const ALL: [Map; 4] = [Map::Turbo, Map::Inferno, Map::Viridis, Map::Gray];

    pub fn label(self) -> &'static str {
        match self {
            Map::Turbo => "Turbo",
            Map::Inferno => "Inferno",
            Map::Viridis => "Viridis",
            Map::Gray => "Gray",
        }
    }

    pub fn next(self) -> Map {
        let i = Map::ALL.iter().position(|m| *m == self).unwrap_or(0);
        Map::ALL[(i + 1) % Map::ALL.len()]
    }

    /// The color of `t` in 0..1 (clamped; NaN is black).
    pub fn rgb(self, t: f64) -> [u8; 3] {
        if !t.is_finite() {
            return [0, 0, 0];
        }
        let x = t.clamp(0.0, 1.0);
        let c = match self {
            Map::Turbo => turbo(x),
            Map::Inferno => poly(x, &INFERNO),
            Map::Viridis => poly(x, &VIRIDIS),
            Map::Gray => [0.08 + 0.9 * x, 0.08 + 0.9 * x, 0.1 + 0.9 * x],
        };
        c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
    }
}

fn turbo(x: f64) -> [f64; 3] {
    let r = 0.13572138
        + x * (4.61539260
            + x * (-42.66032258 + x * (132.13108234 + x * (-152.94239396 + x * 59.28637943))));
    let g = 0.09140261
        + x * (2.19418839
            + x * (4.84296658 + x * (-14.18503333 + x * (4.27729857 + x * 2.82956604))));
    let b = 0.10667330
        + x * (12.64194608
            + x * (-60.58204836 + x * (110.36276771 + x * (-89.90310912 + x * 27.34824973))));
    [r, g, b]
}

fn poly(x: f64, c: &[[f64; 3]; 7]) -> [f64; 3] {
    let mut out = [0.0; 3];
    for (k, o) in out.iter_mut().enumerate() {
        let mut v = c[6][k];
        for i in (0..6).rev() {
            v = c[i][k] + x * v;
        }
        *o = v;
    }
    out
}

const INFERNO: [[f64; 3]; 7] = [
    [
        0.000_218_940_369_119_226_5,
        0.001_651_004_631_001_012,
        -0.019_480_898_437_091_84,
    ],
    [
        0.106_513_419_485_611_6,
        0.563_956_436_788_409_1,
        3.932_712_388_889_277,
    ],
    [
        11.602_493_082_471_87,
        -3.972_853_965_665_698,
        -15.942_394_106_291_4,
    ],
    [
        -41.703_996_131_394_59,
        17.436_398_882_053_13,
        44.354_145_198_728_13,
    ],
    [
        77.162_935_699_427,
        -33.402_358_942_100_92,
        -81.807_309_257_389_93,
    ],
    [
        -71.319_428_244_992_14,
        32.626_064_263_977_23,
        73.209_519_858_032_02,
    ],
    [
        25.131_126_224_773_41,
        -12.242_668_952_385_67,
        -23.070_325_002_871_72,
    ],
];

const VIRIDIS: [[f64; 3]; 7] = [
    [
        0.277_727_327_223_417_7,
        0.005_407_344_544_966_578,
        0.334_099_805_335_306_1,
    ],
    [
        0.105_093_043_108_577_4,
        1.404_613_529_898_575,
        1.384_590_162_594_685,
    ],
    [
        -0.330_861_828_725_556_3,
        0.214_847_559_468_213,
        0.095_095_163_028_236_59,
    ],
    [
        -4.634_230_498_983_486,
        -5.799_100_973_351_585,
        -19.332_440_956_279_87,
    ],
    [
        6.228_269_936_347_081,
        14.179_933_366_805_09,
        56.690_552_600_681_05,
    ],
    [
        4.776_384_997_670_288,
        -13.745_145_377_746_01,
        -65.353_032_633_372_34,
    ],
    [
        -5.435_455_855_934_631,
        4.645_852_612_178_535,
        26.312_435_249_583_2,
    ],
];

/// −1 blue, 0 near white, +1 red.
pub fn diverging(r: f64) -> [u8; 3] {
    if !r.is_finite() {
        return [60, 60, 60];
    }
    let t = r.clamp(-1.0, 1.0);
    let (lo, mid, hi) = ([0x2B, 0x6C, 0xD8], [0xE8, 0xE8, 0xEC], [0xE0, 0x3E, 0x3A]);
    let (a, b, k) = if t < 0.0 { (mid, lo, -t) } else { (mid, hi, t) };
    let mix = |i: usize| (f64::from(a[i]) + (f64::from(b[i]) - f64::from(a[i])) * k).round() as u8;
    [mix(0), mix(1), mix(2)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_run_dark_to_bright_and_stay_in_range() {
        for m in Map::ALL {
            let lo = m.rgb(0.0);
            let hi = m.rgb(1.0);
            let sum = |c: [u8; 3]| c.iter().map(|&v| u32::from(v)).sum::<u32>();
            if m != Map::Turbo {
                assert!(sum(lo) < sum(hi), "{m:?}");
            }
            let _ = m.rgb(f64::NAN);
        }
        assert_eq!(Map::Turbo.next(), Map::Inferno);
        assert!(diverging(1.0)[0] > diverging(1.0)[2]);
        assert!(diverging(-1.0)[2] > diverging(-1.0)[0]);
    }
}
