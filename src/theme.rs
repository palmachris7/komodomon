use ratatui::style::Color;

// Nord-inspired palette (Polar Night, Snow Storm, Frost, Aurora).
pub const ACCENT: Color = Color::Rgb(136, 192, 208); // nord8
pub const COOL: Color = Color::Rgb(163, 190, 140); // nord14
pub const WARM: Color = Color::Rgb(235, 203, 139); // nord13
pub const HOT: Color = Color::Rgb(191, 97, 106); // nord11
pub const DIM: Color = Color::Rgb(123, 136, 161); // muted nord3+
pub const BORDER_NORMAL: Color = Color::Rgb(76, 86, 106); // nord3
pub const TITLE: Color = Color::Rgb(136, 192, 208); // nord8
pub const FROST: Color = Color::Rgb(129, 161, 193); // nord9
#[allow(dead_code)]
pub const GAUGE_BG: Color = Color::Rgb(59, 66, 82); // nord1
pub const BRIGHT: Color = Color::Rgb(216, 222, 233); // nord4

pub fn usage_color(pct: f32) -> Color {
    if pct < 45.0 {
        COOL
    } else if pct < 75.0 {
        WARM
    } else {
        HOT
    }
}

pub fn temp_color(t: f32) -> Color {
    if t < 60.0 {
        COOL
    } else if t < 85.0 {
        WARM
    } else {
        HOT
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Hsl {
    pub h: f32, // 0..360
    pub s: f32, // 0..1
    pub l: f32, // 0..1
}

impl Hsl {
    pub fn new(h: f32, s: f32, l: f32) -> Self {
        Self { h, s, l }
    }

    pub fn to_rgb(self) -> (u8, u8, u8) {
        let c = (1.0 - (2.0 * self.l - 1.0).abs()) * self.s;
        let h_prime = self.h / 60.0;
        let x = c * (1.0 - (h_prime % 2.0 - 1.0).abs());
        let m = self.l - c / 2.0;

        let (r1, g1, b1) = if h_prime < 1.0 {
            (c, x, 0.0)
        } else if h_prime < 2.0 {
            (x, c, 0.0)
        } else if h_prime < 3.0 {
            (0.0, c, x)
        } else if h_prime < 4.0 {
            (0.0, x, c)
        } else if h_prime < 5.0 {
            (x, 0.0, c)
        } else {
            (c, 0.0, x)
        };

        (
            ((r1 + m) * 255.0) as u8,
            ((g1 + m) * 255.0) as u8,
            ((b1 + m) * 255.0) as u8,
        )
    }

    pub fn to_color(self) -> Color {
        let (r, g, b) = self.to_rgb();
        Color::Rgb(r, g, b)
    }
}

fn lerp_hue(h1: f32, h2: f32, t: f32) -> f32 {
    let mut diff = h2 - h1;
    if diff > 180.0 {
        diff -= 360.0;
    } else if diff < -180.0 {
        diff += 360.0;
    }
    (h1 + diff * t).rem_euclid(360.0)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[derive(Clone)]
pub struct GradientPalette {
    stops: Vec<(f32, Hsl)>,
}

impl GradientPalette {
    pub fn new(stops: Vec<(f32, Hsl)>) -> Self {
        Self { stops }
    }

    pub fn color_at(&self, t: f32) -> Color {
        let t = t.clamp(0.0, 1.0);

        if self.stops.is_empty() {
            return Color::White;
        }
        if self.stops.len() == 1 {
            return self.stops[0].1.to_color();
        }

        // Find bracketing stops
        let mut lo = 0;
        let mut hi = self.stops.len() - 1;
        for (i, &(pos, _)) in self.stops.iter().enumerate() {
            if pos <= t {
                lo = i;
            }
            if pos >= t && i < hi {
                hi = i;
                break;
            }
        }

        if lo == hi {
            return self.stops[lo].1.to_color();
        }

        let (pos_lo, col_lo) = self.stops[lo];
        let (pos_hi, col_hi) = self.stops[hi];
        let local_t = if (pos_hi - pos_lo).abs() < f32::EPSILON {
            0.0
        } else {
            (t - pos_lo) / (pos_hi - pos_lo)
        };

        Hsl::new(
            lerp_hue(col_lo.h, col_hi.h, local_t),
            lerp(col_lo.s, col_hi.s, local_t),
            lerp(col_lo.l, col_hi.l, local_t),
        )
        .to_color()
    }
}

// Predefined Nord-inspired palettes

/// Nord Frost -> Aurora: Blue -> Teal -> Green -> Yellow -> Red (utilization)
pub fn cpu_palette() -> GradientPalette {
    GradientPalette::new(vec![
        (0.0, Hsl::new(210.0, 0.34, 0.63)),  // nord9  #81A1C1
        (0.3, Hsl::new(179.0, 0.25, 0.65)),  // nord7  #8FBCBB
        (0.55, Hsl::new(92.0, 0.28, 0.65)),  // nord14 #A3BE8C
        (0.75, Hsl::new(40.0, 0.70, 0.73)),  // nord13 #EBCB8B
        (0.9, Hsl::new(14.0, 0.50, 0.63)),   // nord12 #D08770
        (1.0, Hsl::new(354.0, 0.42, 0.56)),  // nord11 #BF616A
    ])
}

/// Nord Frost/Aurora: Teal -> Green -> Yellow -> Red (power)
pub fn power_palette() -> GradientPalette {
    GradientPalette::new(vec![
        (0.0, Hsl::new(179.0, 0.25, 0.65)),  // nord7  #8FBCBB
        (0.4, Hsl::new(92.0, 0.28, 0.65)),   // nord14 #A3BE8C
        (0.7, Hsl::new(40.0, 0.70, 0.73)),   // nord13 #EBCB8B
        (1.0, Hsl::new(354.0, 0.42, 0.56)),  // nord11 #BF616A
    ])
}

/// Nord Frost: calm blue -> cyan -> teal (network/disk throughput, never alarming)
pub fn io_palette() -> GradientPalette {
    GradientPalette::new(vec![
        (0.0, Hsl::new(213.0, 0.32, 0.52)),  // nord10 #5E81AC
        (0.45, Hsl::new(210.0, 0.34, 0.63)), // nord9  #81A1C1
        (0.8, Hsl::new(193.0, 0.43, 0.67)),  // nord8  #88C0D0
        (1.0, Hsl::new(179.0, 0.25, 0.65)),  // nord7  #8FBCBB
    ])
}

/// Nord Frost -> Aurora: Blue -> Cyan -> Yellow -> Orange -> Red (temperature)
pub fn temp_palette() -> GradientPalette {
    GradientPalette::new(vec![
        (0.0, Hsl::new(210.0, 0.34, 0.63)),  // nord9  #81A1C1
        (0.35, Hsl::new(193.0, 0.43, 0.67)), // nord8  #88C0D0
        (0.6, Hsl::new(40.0, 0.70, 0.73)),   // nord13 #EBCB8B
        (0.8, Hsl::new(14.0, 0.50, 0.63)),   // nord12 #D08770
        (1.0, Hsl::new(354.0, 0.42, 0.56)),  // nord11 #BF616A
    ])
}
