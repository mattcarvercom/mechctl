//! Tray icon: a rounded tile. The letter is the fan profile. The power profile
//! is shown twice: as the tile colour and as a three-pip level meter along the
//! bottom (1 = power saver, 2 = balanced, 3 = performance), so it still reads
//! without colour. Drawn with a tiny anti-aliased stroke rasteriser so it needs no
//! font, no image files and scales to any size the shell asks for.

type P = (f32, f32);

/// Strokes of a glyph in a unit box (x 0..1 left to right, y 0..1 top to bottom).
fn glyph(c: char) -> &'static [&'static [P]] {
    match c {
        'A' => &[&[(0.0, 1.0), (0.5, 0.0), (1.0, 1.0)], &[(0.2, 0.68), (0.8, 0.68)]],
        'S' => &[&[
            (0.95, 0.15),
            (0.75, 0.02),
            (0.3, 0.02),
            (0.05, 0.2),
            (0.1, 0.42),
            (0.5, 0.5),
            (0.9, 0.6),
            (0.95, 0.8),
            (0.7, 0.98),
            (0.25, 0.98),
            (0.05, 0.85),
        ]],
        'B' => &[
            &[(0.05, 0.0), (0.05, 1.0)],
            &[(0.05, 0.0), (0.6, 0.0), (0.9, 0.12), (0.9, 0.38), (0.6, 0.5), (0.05, 0.5)],
            &[(0.6, 0.5), (0.95, 0.62), (0.95, 0.88), (0.65, 1.0), (0.05, 1.0)],
        ],
        'P' => &[&[
            (0.05, 1.0),
            (0.05, 0.0),
            (0.6, 0.0),
            (0.92, 0.13),
            (0.92, 0.4),
            (0.6, 0.53),
            (0.05, 0.53),
        ]],
        'M' => &[&[(0.05, 1.0), (0.05, 0.0), (0.5, 0.62), (0.95, 0.0), (0.95, 1.0)]],
        'C' => &[&[
            (0.95, 0.15),
            (0.7, 0.02),
            (0.3, 0.02),
            (0.05, 0.22),
            (0.05, 0.78),
            (0.3, 0.98),
            (0.7, 0.98),
            (0.95, 0.85),
        ]],
        _ => &[&[(0.2, 0.5), (0.8, 0.5)]], // "-" for unknown
    }
}

fn dist_to_segment(p: P, a: P, b: P) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 {
        0.0
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0)
    };
    let (cx, cy) = (a.0 + t * dx, a.1 + t * dy);
    ((p.0 - cx).powi(2) + (p.1 - cy).powi(2)).sqrt()
}

/// Is the point (in tile units 0..1) inside the rounded tile?
fn in_tile(x: f32, y: f32, r: f32) -> bool {
    let cx = x.clamp(r, 1.0 - r);
    let cy = y.clamp(r, 1.0 - r);
    (x - cx).powi(2) + (y - cy).powi(2) <= r * r
}

/// Pip layout in tile units: three bars along the bottom, centred.
const PIP_W: f32 = 0.19;
const PIP_GAP: f32 = 0.07;
const PIP_Y: (f32, f32) = (0.77, 0.89);

fn pip_at(x: f32, y: f32) -> Option<usize> {
    if y < PIP_Y.0 || y > PIP_Y.1 {
        return None;
    }
    let total = 3.0 * PIP_W + 2.0 * PIP_GAP;
    let x0 = (1.0 - total) / 2.0;
    (0..3).find(|i| {
        let a = x0 + *i as f32 * (PIP_W + PIP_GAP);
        x >= a && x <= a + PIP_W
    })
}

/// Render a `size` x `size` tile as ARGB32 in network byte order (A, R, G, B bytes),
/// the format StatusNotifierItem pixmaps use. `level` (0..=3) is how many pips are lit.
pub fn render(size: u32, letter: char, bg: [u8; 3], level: u8) -> Vec<u8> {
    const SS: u32 = 4; // supersampling per axis
    let strokes = glyph(letter);
    // glyph box inside the tile (upper part; the pips take the bottom)
    let (gw, gh) = (0.40_f32, 0.46_f32);
    let (gx0, gy0) = ((1.0 - gw) / 2.0, 0.13_f32);
    let half_w = 0.07_f32; // half stroke width in tile units
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for px in 0..size {
            let (mut tile, mut ink) = (0u32, 0u32);
            for sy in 0..SS {
                for sx in 0..SS {
                    let x = (px as f32 + (sx as f32 + 0.5) / SS as f32) / size as f32;
                    let y = (py as f32 + (sy as f32 + 0.5) / SS as f32) / size as f32;
                    if !in_tile(x, y, 0.22) {
                        continue;
                    }
                    tile += 1;
                    let p = ((x - gx0) / gw, (y - gy0) / gh);
                    // distance in tile units: scale the unit box back
                    let hit = strokes.iter().any(|s| {
                        s.windows(2).any(|w| {
                            let a = (w[0].0 * gw, w[0].1 * gh);
                            let b = (w[1].0 * gw, w[1].1 * gh);
                            dist_to_segment((p.0 * gw, p.1 * gh), a, b) <= half_w
                        })
                    });
                    if hit {
                        ink += 255;
                    } else if let Some(i) = pip_at(x, y) {
                        // lit pips are solid, unlit ones faint
                        ink += if (i as u8) < level { 255 } else { 70 };
                    }
                }
            }
            let n = SS * SS;
            let alpha = (tile * 255 / n) as u8;
            // letter coverage blends white over the background colour
            let w = ink.checked_div(tile).unwrap_or(0);
            let mix = |c: u8| ((c as u32 * (255 - w) + 255 * w) / 255) as u8;
            out.extend_from_slice(&[alpha, mix(bg[0]), mix(bg[1]), mix(bg[2])]);
        }
    }
    out
}

/// Draw an "update available" dot in the top right corner of a tile made by `render` (ARGB32, A first): an amber disc
/// with a ring in the tile's dark shade so it reads on any panel.
pub fn badge(size: u32, tile: &mut [u8]) {
    const SS: u32 = 4;
    let (cx, cy, r, ring) = (0.80_f32, 0.20_f32, 0.15_f32, 0.05_f32);
    for py in 0..size {
        for px in 0..size {
            let (mut dot, mut edge) = (0u32, 0u32);
            for sy in 0..SS {
                for sx in 0..SS {
                    let x = (px as f32 + (sx as f32 + 0.5) / SS as f32) / size as f32;
                    let y = (py as f32 + (sy as f32 + 0.5) / SS as f32) / size as f32;
                    let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
                    if d <= r {
                        dot += 1;
                    } else if d <= r + ring {
                        edge += 1;
                    }
                }
            }
            let i = ((py * size + px) * 4) as usize;
            let n = SS * SS;
            // the ring first (dark, opaque), then the dot over it
            let blend = |t: &mut [u8], c: [u8; 3], cover: u32| {
                if cover == 0 {
                    return;
                }
                let a = t[0] as u32;
                let na = cover * 255 / n;
                let out_a = na + a * (255 - na) / 255;
                for k in 0..3 {
                    t[1 + k] = ((c[k] as u32 * na + t[1 + k] as u32 * a * (255 - na) / 255) / out_a.max(1)) as u8;
                }
                t[0] = out_a as u8;
            };
            let px4 = &mut tile[i..i + 4];
            blend(px4, [0x14, 0x15, 0x1c], edge + dot);
            blend(px4, BADGE, dot);
        }
    }
}

/// The badge colour: amber, not the red/green the power profiles already use.
const BADGE: [u8; 3] = [0xff, 0xb0, 0x20];

pub fn fan_letter(profile: Option<&str>) -> char {
    match profile {
        Some("Auto") => 'A',
        Some("Silent") => 'S',
        Some("Balanced") => 'B',
        Some("Performance") => 'P',
        Some("Max") => 'M',
        Some(_) => 'C', // a custom profile
        None => '-',
    }
}

/// Lit pips for a power profile.
pub fn power_level(profile: Option<&str>) -> u8 {
    match profile {
        Some("power-saver") => 1,
        Some("balanced") => 2,
        Some("performance") => 3,
        _ => 0,
    }
}

pub fn power_color(profile: Option<&str>) -> [u8; 3] {
    match profile {
        Some("power-saver") => [0x2e, 0x9e, 0x6b],
        Some("balanced") => [0x5e, 0x5a, 0xe4],
        Some("performance") => [0xe0, 0x53, 0x3d],
        _ => [0x5a, 0x5d, 0x6b],
    }
}

// ---- application icon --------------------------------------------------------

const APP_BG: [u8; 3] = [0x5e, 0x5a, 0xe4];
const APP_BLADES: usize = 4;
/// Half stroke width of a blade and hub radius, in unit coordinates.
const BLADE_HALF_W: f32 = 0.056;
const HUB_R: f32 = 0.078;

/// The fan blades as polylines in unit coordinates (centre 0.5, 0.5): each sweeps out from the hub
/// and bends, which reads as rotation. The SVG and the PNGs are both made from these points.
pub fn fan_blades() -> Vec<Vec<(f32, f32)>> {
    (0..APP_BLADES)
        .map(|k| {
            let a0 = std::f32::consts::TAU * k as f32 / APP_BLADES as f32;
            (0..=28)
                .map(|i| {
                    let t = i as f32 / 28.0;
                    // start clear of the hub so it reads as a separate centre
                    let r = 0.17 + 0.23 * t;
                    let a = a0 + 0.95 * t * t + 0.6 * t;
                    (0.5 + r * a.cos(), 0.5 + r * a.sin())
                })
                .collect()
        })
        .collect()
}

/// Render the application icon as straight (non-premultiplied) RGBA, `size` x `size`.
pub fn render_app(size: u32) -> Vec<u8> {
    const SS: u32 = 4;
    let blades = fan_blades();
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for px in 0..size {
            let (mut tile, mut ink) = (0u32, 0u32);
            for sy in 0..SS {
                for sx in 0..SS {
                    let x = (px as f32 + (sx as f32 + 0.5) / SS as f32) / size as f32;
                    let y = (py as f32 + (sy as f32 + 0.5) / SS as f32) / size as f32;
                    if !in_tile(x, y, 0.22) {
                        continue;
                    }
                    tile += 1;
                    let hub = ((x - 0.5).powi(2) + (y - 0.5).powi(2)).sqrt() <= HUB_R;
                    if hub
                        || blades
                            .iter()
                            .any(|b| b.windows(2).any(|w| dist_to_segment((x, y), w[0], w[1]) <= BLADE_HALF_W))
                    {
                        ink += 1;
                    }
                }
            }
            let a = (tile * 255 / (SS * SS)) as u8;
            let w = ink * 255 / tile.max(1);
            let mix = |c: u8| ((c as u32 * (255 - w) + 255 * w) / 255) as u8;
            out.extend_from_slice(&[mix(APP_BG[0]), mix(APP_BG[1]), mix(APP_BG[2]), a]);
        }
    }
    out
}

/// The same icon as a scalable SVG (512 x 512 viewBox), for the icon theme and the README.
pub fn app_icon_svg() -> String {
    let u = 512.0_f32;
    let mut s = String::new();
    s.push_str(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {u} {u}\" width=\"{u}\" height=\"{u}\">\n  <title>MechRevo Control</title>\n"
    ));
    s.push_str(&format!(
        "  <rect width=\"{u}\" height=\"{u}\" rx=\"{:.1}\" fill=\"#{:02x}{:02x}{:02x}\"/>\n",
        0.22 * u,
        APP_BG[0],
        APP_BG[1],
        APP_BG[2]
    ));
    s.push_str(&format!(
        "  <g fill=\"none\" stroke=\"#ffffff\" stroke-width=\"{:.1}\" stroke-linecap=\"round\" stroke-linejoin=\"round\">\n",
        BLADE_HALF_W * 2.0 * u
    ));
    for b in fan_blades() {
        let pts: Vec<String> = b.iter().map(|(x, y)| format!("{:.1},{:.1}", x * u, y * u)).collect();
        s.push_str(&format!("    <polyline points=\"{}\"/>\n", pts.join(" ")));
    }
    s.push_str("  </g>\n");
    s.push_str(&format!(
        "  <circle cx=\"{0:.1}\" cy=\"{0:.1}\" r=\"{1:.1}\" fill=\"#ffffff\"/>\n</svg>\n",
        0.5 * u,
        HUB_R * u
    ));
    s
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_badge_marks_the_corner_and_leaves_the_rest() {
        let plain = super::render(32, 'A', [10, 120, 60], 2);
        let mut marked = plain.clone();
        super::badge(32, &mut marked);
        let at = |t: &Vec<u8>, x: usize, y: usize| t[(y * 32 + x) * 4..(y * 32 + x) * 4 + 4].to_vec();
        assert_ne!(at(&plain, 24, 8), at(&marked, 24, 8), "the corner has the dot");
        assert_eq!(at(&marked, 24, 8)[0], 255, "and it is opaque");
        assert_eq!(at(&plain, 6, 26), at(&marked, 6, 26), "the opposite corner is untouched");
    }

    use super::*;

    fn px(buf: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    }

    #[test]
    fn right_size_and_rounded_transparent_corners() {
        for size in [16, 22, 32, 48, 64] {
            let b = render(size, 'A', [0x5e, 0x5a, 0xe4], 2);
            assert_eq!(b.len() as u32, size * size * 4);
            assert_eq!(px(&b, size, 0, 0)[0], 0, "corner is transparent at {size}px");
            assert_eq!(px(&b, size, size / 2, 1)[0], 255, "top edge middle is opaque at {size}px");
        }
    }

    #[test]
    fn background_is_the_power_colour_and_letter_is_white() {
        let bg = [0xe0, 0x53, 0x3d];
        let b = render(64, 'M', bg, 3);
        // a point inside the tile away from the glyph and the pips
        let p = px(&b, 64, 6, 32);
        assert_eq!(&p[1..], &bg, "plain tile area shows the power colour");
        let white = b
            .chunks(4)
            .filter(|c| c[1] > 240 && c[2] > 240 && c[3] > 240 && c[0] == 255)
            .count();
        assert!(white > 60, "letter pixels present ({white})");
    }

    #[test]
    fn every_profile_letter_draws_something_distinct() {
        let mut seen = std::collections::HashSet::new();
        for c in ['A', 'S', 'B', 'P', 'M', 'C', '-'] {
            let b = render(32, c, [0, 0, 0], 2);
            assert!(b.chunks(4).any(|p| p[1] > 200), "{c} has ink");
            assert!(seen.insert(b), "{c} differs from the others");
        }
    }

    #[test]
    fn power_is_shown_as_pips_as_well_as_colour() {
        // same colour and letter: only the pip count differs, and more pips = more ink
        let ink = |lvl| {
            render(64, 'A', [0x5e, 0x5a, 0xe4], lvl)
                .chunks(4)
                .filter(|p| p[1] > 200 && p[2] > 200 && p[3] > 230)
                .count()
        };
        let (a, b, c) = (ink(1), ink(2), ink(3));
        assert!(a < b && b < c, "pip ink grows with the level: {a} {b} {c}");
        let sheet: std::collections::HashSet<_> = (0..=3).map(|l| render(22, 'A', [0x5e, 0x5a, 0xe4], l)).collect();
        assert_eq!(sheet.len(), 4, "each level is visibly different even at 22 px");
        assert_eq!(
            (
                power_level(Some("power-saver")),
                power_level(Some("balanced")),
                power_level(Some("performance")),
                power_level(None)
            ),
            (1, 2, 3, 0)
        );
    }

    #[test]
    fn app_icon_is_a_rounded_indigo_tile_with_a_white_fan() {
        let b = render_app(64);
        assert_eq!(b.len(), 64 * 64 * 4);
        assert_eq!(b[3], 0, "corner is transparent");
        let at = |x: usize, y: usize| &b[(y * 64 + x) * 4..(y * 64 + x) * 4 + 4];
        assert_eq!(at(32, 32), [255, 255, 255, 255], "the hub is white");
        // near the top-left corner, inside the rounded tile and further from the centre than any blade reaches
        assert_eq!(at(6, 6), [0x5e, 0x5a, 0xe4, 255], "plain tile area is the accent colour");
        let white = b
            .chunks(4)
            .filter(|p| p[0] > 240 && p[1] > 240 && p[2] > 240 && p[3] == 255)
            .count();
        assert!(white > 300, "blades are drawn ({white} px)");
    }

    #[test]
    fn app_icon_svg_matches_the_geometry() {
        let svg = app_icon_svg();
        assert_eq!(svg.matches("<polyline").count(), fan_blades().len());
        assert!(svg.contains("#5e5ae4") && svg.contains("viewBox=\"0 0 512 512\""));
        assert!(svg.trim_end().ends_with("</svg>"));
    }

    #[test]
    fn letters_and_colours_follow_profiles() {
        assert_eq!(fan_letter(Some("Auto")), 'A');
        assert_eq!(fan_letter(Some("Max")), 'M');
        assert_eq!(fan_letter(Some("Quiet desk")), 'C');
        assert_eq!(fan_letter(None), '-');
        assert_ne!(power_color(Some("power-saver")), power_color(Some("balanced")));
        assert_ne!(power_color(Some("balanced")), power_color(Some("performance")));
    }
}
