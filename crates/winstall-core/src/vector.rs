//! 高速 VectorDrawable / AdaptiveIcon / Shape 软件光栅化与图标管线。
//!
//! 相比旧版 TypeScript 实现修复了以下 bug：
//! 1. `composite_coverage` 正确乘入 ARGB 颜色的高 8 位 alpha（修复 `#00000000` 透明边框被画成实心黑块的严重视觉 bug）。
//! 2. 开放路径（无 `Z/z`）描边不再强制闭合首尾连线。
//! 3. 支持 2 点直线路径（`M x0 y0 L x1 y1`）的描边，不再因 `< 3` 点被丢弃。
//! 4. 完整支持 SVG 紧凑弧标志语法（如 `a10,10 0 0110,10` 中紧贴的 `0`/`1` 标志位）。
//! 5. 自适应图标 (`<adaptive-icon>`) 支持位图图层与矢量图层混合叠加，不再丢失位图背景或前景。
//! 6. 直接输出 RGBA8 像素缓冲 (`IconRgba`)，彻底省去 PNG 编解码与 Base64 转换开销。

use std::f32::consts::PI;

use crate::arsc::ArscTable;
use crate::axml::{parse_axml, AxmlNode, AxmlValue};
use crate::types::IconRgba;
use crate::zip::ZipReader;

const ICON_SIZE: usize = 128;
const MAX_ICON_BYTES: usize = 1024 * 1024;
const MAX_DRAWABLE_DEPTH: usize = 6;
const SUB_SAMPLES: usize = 4;

/* ------------------------------ 浮点 RGBA 画布 ------------------------------ */

#[derive(Clone)]
struct Canvas {
    size: usize,
    r: Vec<f32>,
    g: Vec<f32>,
    b: Vec<f32>,
    a: Vec<f32>,
}

impl Canvas {
    fn new(size: usize) -> Self {
        let n = size * size;
        Self {
            size,
            r: vec![0.0; n],
            g: vec![0.0; n],
            b: vec![0.0; n],
            a: vec![0.0; n],
        }
    }

    #[inline]
    fn blend_pixel(&mut self, i: usize, sr: f32, sg: f32, sb: f32, sa: f32) {
        if sa <= 0.0 {
            return;
        }
        let da = self.a[i];
        let oa = sa + da * (1.0 - sa);
        if oa <= 0.0 {
            self.a[i] = 0.0;
            return;
        }
        let w = da * (1.0 - sa);
        self.r[i] = (sr * sa + self.r[i] * w) / oa;
        self.g[i] = (sg * sa + self.g[i] * w) / oa;
        self.b[i] = (sb * sa + self.b[i] * w) / oa;
        self.a[i] = oa;
    }

    fn composite_coverage(&mut self, cov: &[f32], argb: u32, extra_alpha: f32) {
        let color_alpha = ((argb >> 24) & 0xff) as f32 / 255.0;
        let alpha = color_alpha * extra_alpha.clamp(0.0, 1.0);
        if alpha <= 0.0 {
            return;
        }
        let cr = ((argb >> 16) & 0xff) as f32 / 255.0;
        let cg = ((argb >> 8) & 0xff) as f32 / 255.0;
        let cb = (argb & 0xff) as f32 / 255.0;
        for (i, &c) in cov.iter().enumerate() {
            if c <= 0.0 {
                continue;
            }
            let a = c.min(1.0) * alpha;
            if a > 0.0 {
                self.blend_pixel(i, cr, cg, cb, a);
            }
        }
    }

    fn fill_solid(&mut self, argb: u32) {
        let ca = ((argb >> 24) & 0xff) as f32 / 255.0;
        if ca <= 0.0 {
            return;
        }
        let cr = ((argb >> 16) & 0xff) as f32 / 255.0;
        let cg = ((argb >> 8) & 0xff) as f32 / 255.0;
        let cb = (argb & 0xff) as f32 / 255.0;
        for i in 0..self.size * self.size {
            self.blend_pixel(i, cr, cg, cb, ca);
        }
    }

    fn composite_canvas(&mut self, over: &Canvas) {
        let n = (self.size * self.size).min(over.size * over.size);
        for i in 0..n {
            self.blend_pixel(i, over.r[i], over.g[i], over.b[i], over.a[i]);
        }
    }

    fn from_rgba(icon: &IconRgba, target_size: usize) -> Self {
        let mut cv = Self::new(target_size);
        if icon.width == 0 || icon.height == 0 {
            return cv;
        }
        let img = image::RgbaImage::from_raw(icon.width, icon.height, icon.pixels.clone());
        let Some(img) = img else {
            return cv;
        };
        let resized = if icon.width as usize == target_size && icon.height as usize == target_size {
            img
        } else {
            image::imageops::resize(
                &img,
                target_size as u32,
                target_size as u32,
                image::imageops::FilterType::Triangle,
            )
        };
        for (i, px) in resized.pixels().enumerate() {
            cv.r[i] = px[0] as f32 / 255.0;
            cv.g[i] = px[1] as f32 / 255.0;
            cv.b[i] = px[2] as f32 / 255.0;
            cv.a[i] = px[3] as f32 / 255.0;
        }
        cv
    }

    fn to_icon_rgba(&self) -> IconRgba {
        let n = self.size * self.size;
        let mut pixels = vec![0u8; n * 4];
        for i in 0..n {
            pixels[i * 4] = (self.r[i].clamp(0.0, 1.0) * 255.0).round() as u8;
            pixels[i * 4 + 1] = (self.g[i].clamp(0.0, 1.0) * 255.0).round() as u8;
            pixels[i * 4 + 2] = (self.b[i].clamp(0.0, 1.0) * 255.0).round() as u8;
            pixels[i * 4 + 3] = (self.a[i].clamp(0.0, 1.0) * 255.0).round() as u8;
        }
        IconRgba {
            width: self.size as u32,
            height: self.size as u32,
            pixels,
        }
    }
}

/* ------------------------------ 扫描线填充 ------------------------------ */

#[derive(Clone)]
struct SubPath {
    pts: Vec<f32>, // [x0, y0, x1, y1, ...]
    closed: bool,
}

#[inline]
fn add_span(cov: &mut [f32], size: usize, row: usize, x0: f32, x1: f32, weight: f32) {
    if x1 <= x0 {
        return;
    }
    let i0 = (x0.floor() as isize).max(0) as usize;
    let i1 = ((x1 - 1e-6).floor() as isize).min(size as isize - 1);
    if i1 < i0 as isize {
        return;
    }
    let base = row * size;
    for px in i0..=(i1 as usize) {
        let l = x0.max(px as f32);
        let r = x1.min((px + 1) as f32);
        if r > l {
            cov[base + px] += (r - l) * weight;
        }
    }
}

fn fill_polygons(polys: &[SubPath], size: usize, even_odd: bool, cov: &mut [f32]) {
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in polys {
        if p.pts.len() < 6 {
            continue;
        }
        for y in p.pts.iter().skip(1).step_by(2) {
            if *y < min_y {
                min_y = *y;
            }
            if *y > max_y {
                max_y = *y;
            }
        }
    }
    if !min_y.is_finite() || !max_y.is_finite() {
        return;
    }
    let row_start = (min_y.floor() as isize).max(0) as usize;
    let row_end = (max_y.ceil() as isize).min(size as isize - 1);
    if row_end < row_start as isize {
        return;
    }

    let weight = 1.0 / SUB_SAMPLES as f32;
    let mut hits: Vec<(f32, i32)> = Vec::with_capacity(32);

    for py in row_start..=(row_end as usize) {
        for sy in 0..SUB_SAMPLES {
            let y = py as f32 + (sy as f32 + 0.5) * weight;
            hits.clear();
            for p in polys {
                let n = p.pts.len();
                if n < 6 {
                    continue;
                }
                let mut ax = p.pts[n - 2];
                let mut ay = p.pts[n - 1];
                for pair in p.pts.chunks_exact(2) {
                    let bx = pair[0];
                    let by = pair[1];
                    if ay != by && ((ay <= y) != (by <= y)) {
                        let x = ax + ((y - ay) / (by - ay)) * (bx - ax);
                        hits.push((x, if by > ay { 1 } else { -1 }));
                    }
                    ax = bx;
                    ay = by;
                }
            }
            if hits.len() < 2 {
                continue;
            }
            hits.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            if even_odd {
                for pair in hits.chunks_exact(2) {
                    add_span(cov, size, py, pair[0].0, pair[1].0, weight);
                }
            } else {
                let mut wind = 0i32;
                let mut start = 0.0f32;
                for &(x, d) in &hits {
                    let prev = wind;
                    wind += d;
                    if prev == 0 && wind != 0 {
                        start = x;
                    } else if prev != 0 && wind == 0 {
                        add_span(cov, size, py, start, x, weight);
                    }
                }
            }
        }
    }
}

/* ------------------------------ SVG pathData 解析 ------------------------------ */

/// 严格按 SVG path 语法扫描数字与弧标志（支持紧凑写法 `a10,10 0 0110,10`）
struct PathScanner<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> PathScanner<'a> {
    fn new(d: &'a str) -> Self {
        Self {
            bytes: d.as_bytes(),
            pos: 0,
        }
    }

    fn skip_sep(&mut self) {
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_whitespace() || b == b',' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek_command(&mut self) -> Option<u8> {
        self.skip_sep();
        let b = *self.bytes.get(self.pos)?;
        if matches!(
            b,
            b'M' | b'm'
                | b'L'
                | b'l'
                | b'H'
                | b'h'
                | b'V'
                | b'v'
                | b'C'
                | b'c'
                | b'S'
                | b's'
                | b'Q'
                | b'q'
                | b'T'
                | b't'
                | b'A'
                | b'a'
                | b'Z'
                | b'z'
        ) {
            Some(b)
        } else {
            None
        }
    }

    fn next_flag(&mut self) -> Option<bool> {
        self.skip_sep();
        let b = *self.bytes.get(self.pos)?;
        match b {
            b'0' => {
                self.pos += 1;
                Some(false)
            }
            b'1' => {
                self.pos += 1;
                Some(true)
            }
            _ => None,
        }
    }

    fn next_number(&mut self) -> Option<f32> {
        self.skip_sep();
        let start = self.pos;
        if self.pos >= self.bytes.len() {
            return None;
        }
        if matches!(self.bytes[self.pos], b'+' | b'-') {
            self.pos += 1;
        }
        let mut has_digit = false;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
            has_digit = true;
        }
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b'.' {
            self.pos += 1;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
                has_digit = true;
            }
        }
        if !has_digit {
            self.pos = start;
            return None;
        }
        if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'e' | b'E') {
            let exp_start = self.pos;
            self.pos += 1;
            if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'+' | b'-') {
                self.pos += 1;
            }
            let mut exp_digits = false;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
                exp_digits = true;
            }
            if !exp_digits {
                self.pos = exp_start;
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).ok()?;
        s.parse::<f32>().ok().filter(|v| v.is_finite())
    }
}

fn cubic_to(
    out: &mut Vec<f32>,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    x: f32,
    y: f32,
) {
    let len = (x1 - x0).hypot(y1 - y0) + (x2 - x1).hypot(y2 - y1) + (x - x2).hypot(y - y2);
    let n = ((len / 6.0).ceil() as usize).clamp(4, 24);
    for i in 1..=n {
        let t = i as f32 / n as f32;
        let mt = 1.0 - t;
        let a = mt * mt * mt;
        let b = 3.0 * mt * mt * t;
        let c = 3.0 * mt * t * t;
        let d = t * t * t;
        out.push(a * x0 + b * x1 + c * x2 + d * x);
        out.push(a * y0 + b * y1 + c * y2 + d * y);
    }
}

fn quad_to(out: &mut Vec<f32>, x0: f32, y0: f32, x1: f32, y1: f32, x: f32, y: f32) {
    let len = (x1 - x0).hypot(y1 - y0) + (x - x1).hypot(y - y1);
    let n = ((len / 6.0).ceil() as usize).clamp(3, 20);
    for i in 1..=n {
        let t = i as f32 / n as f32;
        let mt = 1.0 - t;
        out.push(mt * mt * x0 + 2.0 * mt * t * x1 + t * t * x);
        out.push(mt * mt * y0 + 2.0 * mt * t * y1 + t * t * y);
    }
}

#[allow(clippy::too_many_arguments)]
fn arc_to(
    out: &mut Vec<f32>,
    x0: f32,
    y0: f32,
    rx_in: f32,
    ry_in: f32,
    phi_deg: f32,
    large_arc: bool,
    sweep: bool,
    x1: f32,
    y1: f32,
) {
    let mut rx = rx_in.abs();
    let mut ry = ry_in.abs();
    if rx < 1e-6 || ry < 1e-6 || (x0 == x1 && y0 == y1) {
        out.push(x1);
        out.push(y1);
        return;
    }
    let phi = phi_deg * PI / 180.0;
    let cos_phi = phi.cos();
    let sin_phi = phi.sin();
    let dx2 = (x0 - x1) * 0.5;
    let dy2 = (y0 - y1) * 0.5;
    let x1p = cos_phi * dx2 + sin_phi * dy2;
    let y1p = -sin_phi * dx2 + cos_phi * dy2;

    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        let s = lambda.sqrt();
        rx *= s;
        ry *= s;
    }
    let rx2 = rx * rx;
    let ry2 = ry * ry;
    let x1p2 = x1p * x1p;
    let y1p2 = y1p * y1p;
    let num = rx2 * ry2 - rx2 * y1p2 - ry2 * x1p2;
    let den = rx2 * y1p2 + ry2 * x1p2;
    let coef = (if large_arc != sweep { 1.0 } else { -1.0 })
        * (if den == 0.0 { 0.0 } else { (num / den).max(0.0).sqrt() });
    let cxp = coef * rx * y1p / ry;
    let cyp = -coef * ry * x1p / rx;
    let cx = cos_phi * cxp - sin_phi * cyp + (x0 + x1) * 0.5;
    let cy = sin_phi * cxp + cos_phi * cyp + (y0 + y1) * 0.5;

    let ang = |ux: f32, uy: f32, vx: f32, vy: f32| -> f32 {
        let dot = ux * vx + uy * vy;
        let len = ux.hypot(uy) * vx.hypot(vy);
        let mut a = (if len == 0.0 { 1.0 } else { (dot / len).clamp(-1.0, 1.0) }).acos();
        if ux * vy - uy * vx < 0.0 {
            a = -a;
        }
        a
    };
    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;
    let theta1 = ang(1.0, 0.0, ux, uy);
    let mut d_theta = ang(ux, uy, vx, vy);
    if !sweep && d_theta > 0.0 {
        d_theta -= 2.0 * PI;
    } else if sweep && d_theta < 0.0 {
        d_theta += 2.0 * PI;
    }
    let steps = ((d_theta.abs() / PI * 24.0).ceil() as usize).clamp(6, 48);
    for i in 1..=steps {
        let t = theta1 + d_theta * (i as f32 / steps as f32);
        let (st, ct) = t.sin_cos();
        out.push(cx + rx * cos_phi * ct - ry * sin_phi * st);
        out.push(cy + rx * sin_phi * ct + ry * cos_phi * st);
    }
}

fn parse_path_data(d: &str) -> Vec<SubPath> {
    let mut sc = PathScanner::new(d);
    let mut subs = Vec::new();
    let mut cur: Vec<f32> = Vec::new();

    let (mut cx, mut cy) = (0.0f32, 0.0f32);
    let (mut sx, mut sy) = (0.0f32, 0.0f32);
    let (mut pcx, mut pcy) = (0.0f32, 0.0f32);
    let (mut pqx, mut pqy) = (0.0f32, 0.0f32);
    let mut cmd = 0u8;
    let mut prev_cmd = 0u8;

    let finish = |subs: &mut Vec<SubPath>, cur: &mut Vec<f32>, closed: bool| {
        if cur.len() >= 4 {
            subs.push(SubPath {
                pts: std::mem::take(cur),
                closed,
            });
        } else {
            cur.clear();
        }
    };

    loop {
        if let Some(c) = sc.peek_command() {
            sc.pos += 1;
            cmd = c;
            if cmd == b'Z' || cmd == b'z' {
                if cur.len() >= 2 {
                    cur.push(sx);
                    cur.push(sy);
                    finish(&mut subs, &mut cur, true);
                }
                cx = sx;
                cy = sy;
                prev_cmd = b'Z';
                continue;
            }
        } else if cmd == 0 {
            break;
        }

        let upper = cmd.to_ascii_uppercase();
        let rel = cmd != upper;
        let ox = if rel { cx } else { 0.0 };
        let oy = if rel { cy } else { 0.0 };

        match upper {
            b'M' => {
                let (Some(a0), Some(a1)) = (sc.next_number(), sc.next_number()) else {
                    break;
                };
                finish(&mut subs, &mut cur, false);
                let (x, y) = (a0 + ox, a1 + oy);
                cur.push(x);
                cur.push(y);
                cx = x;
                cy = y;
                sx = x;
                sy = y;
                cmd = if rel { b'l' } else { b'L' };
            }
            b'L' => {
                let (Some(a0), Some(a1)) = (sc.next_number(), sc.next_number()) else {
                    break;
                };
                cx = a0 + ox;
                cy = a1 + oy;
                cur.push(cx);
                cur.push(cy);
            }
            b'H' => {
                let Some(a0) = sc.next_number() else { break };
                cx = a0 + ox;
                cur.push(cx);
                cur.push(cy);
            }
            b'V' => {
                let Some(a0) = sc.next_number() else { break };
                cy = a0 + oy;
                cur.push(cx);
                cur.push(cy);
            }
            b'C' => {
                let (Some(a0), Some(a1), Some(a2), Some(a3), Some(a4), Some(a5)) = (
                    sc.next_number(),
                    sc.next_number(),
                    sc.next_number(),
                    sc.next_number(),
                    sc.next_number(),
                    sc.next_number(),
                ) else {
                    break;
                };
                let (x1, y1, x2, y2, x, y) =
                    (a0 + ox, a1 + oy, a2 + ox, a3 + oy, a4 + ox, a5 + oy);
                cubic_to(&mut cur, cx, cy, x1, y1, x2, y2, x, y);
                pcx = x2;
                pcy = y2;
                cx = x;
                cy = y;
            }
            b'S' => {
                let (Some(a0), Some(a1), Some(a2), Some(a3)) = (
                    sc.next_number(),
                    sc.next_number(),
                    sc.next_number(),
                    sc.next_number(),
                ) else {
                    break;
                };
                let (x2, y2, x, y) = (a0 + ox, a1 + oy, a2 + ox, a3 + oy);
                let smooth = matches!(prev_cmd, b'C' | b'S');
                let (x1, y1) = if smooth {
                    (2.0 * cx - pcx, 2.0 * cy - pcy)
                } else {
                    (cx, cy)
                };
                cubic_to(&mut cur, cx, cy, x1, y1, x2, y2, x, y);
                pcx = x2;
                pcy = y2;
                cx = x;
                cy = y;
            }
            b'Q' => {
                let (Some(a0), Some(a1), Some(a2), Some(a3)) = (
                    sc.next_number(),
                    sc.next_number(),
                    sc.next_number(),
                    sc.next_number(),
                ) else {
                    break;
                };
                let (x1, y1, x, y) = (a0 + ox, a1 + oy, a2 + ox, a3 + oy);
                quad_to(&mut cur, cx, cy, x1, y1, x, y);
                pqx = x1;
                pqy = y1;
                cx = x;
                cy = y;
            }
            b'T' => {
                let (Some(a0), Some(a1)) = (sc.next_number(), sc.next_number()) else {
                    break;
                };
                let (x, y) = (a0 + ox, a1 + oy);
                let smooth = matches!(prev_cmd, b'Q' | b'T');
                let (x1, y1) = if smooth {
                    (2.0 * cx - pqx, 2.0 * cy - pqy)
                } else {
                    (cx, cy)
                };
                quad_to(&mut cur, cx, cy, x1, y1, x, y);
                pqx = x1;
                pqy = y1;
                cx = x;
                cy = y;
            }
            b'A' => {
                let (Some(rx), Some(ry), Some(rot), Some(la), Some(sw), Some(ax), Some(ay)) = (
                    sc.next_number(),
                    sc.next_number(),
                    sc.next_number(),
                    sc.next_flag(),
                    sc.next_flag(),
                    sc.next_number(),
                    sc.next_number(),
                ) else {
                    break;
                };
                let (x, y) = (ax + ox, ay + oy);
                arc_to(&mut cur, cx, cy, rx, ry, rot, la, sw, x, y);
                cx = x;
                cy = y;
            }
            _ => break,
        }
        prev_cmd = upper;
    }

    finish(&mut subs, &mut cur, false);
    subs
}

/* ------------------------------ 仿射变换与 Vector ------------------------------ */

type Mat = [f32; 6];

fn mat_mul(m: Mat, n: Mat) -> Mat {
    [
        m[0] * n[0] + m[2] * n[1],
        m[1] * n[0] + m[3] * n[1],
        m[0] * n[2] + m[2] * n[3],
        m[1] * n[2] + m[3] * n[3],
        m[0] * n[4] + m[2] * n[5] + m[4],
        m[1] * n[4] + m[3] * n[5] + m[5],
    ]
}

fn transform_polys(polys: &[SubPath], m: Mat) -> Vec<SubPath> {
    let [a, b, c, d, e, f] = m;
    polys
        .iter()
        .map(|p| {
            let mut pts = Vec::with_capacity(p.pts.len());
            for pair in p.pts.chunks_exact(2) {
                let (x, y) = (pair[0], pair[1]);
                pts.push(a * x + c * y + e);
                pts.push(b * x + d * y + f);
            }
            SubPath {
                pts,
                closed: p.closed,
            }
        })
        .collect()
}

fn group_matrix(node: &AxmlNode) -> Mat {
    let tx = node.attr_f64("translateX").unwrap_or(0.0) as f32;
    let ty = node.attr_f64("translateY").unwrap_or(0.0) as f32;
    let sx = node.attr_f64("scaleX").unwrap_or(1.0) as f32;
    let sy = node.attr_f64("scaleY").unwrap_or(1.0) as f32;
    let rot = node.attr_f64("rotation").unwrap_or(0.0) as f32;
    let px = node.attr_f64("pivotX").unwrap_or(0.0) as f32;
    let py = node.attr_f64("pivotY").unwrap_or(0.0) as f32;
    let (sin, cos) = (rot * PI / 180.0).sin_cos();

    let mut m: Mat = [1.0, 0.0, 0.0, 1.0, -px, -py];
    m = mat_mul([sx, 0.0, 0.0, sy, 0.0, 0.0], m);
    m = mat_mul([cos, sin, -sin, cos, 0.0, 0.0], m);
    mat_mul([1.0, 0.0, 0.0, 1.0, px + tx, py + ty], m)
}

fn parse_hex_color(s: &str) -> Option<u32> {
    let h = s.trim().strip_prefix('#')?;
    match h.len() {
        3 => {
            let r = u8::from_str_radix(&h[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&h[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&h[2..3], 16).ok()? * 17;
            Some(0xff00_0000 | ((r as u32) << 16) | ((g as u32) << 8) | b as u32)
        }
        4 => {
            let a = u8::from_str_radix(&h[0..1], 16).ok()? * 17;
            let r = u8::from_str_radix(&h[1..2], 16).ok()? * 17;
            let g = u8::from_str_radix(&h[2..3], 16).ok()? * 17;
            let b = u8::from_str_radix(&h[3..4], 16).ok()? * 17;
            Some(((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | b as u32)
        }
        6 => u32::from_str_radix(h, 16).ok().map(|rgb| 0xff00_0000 | rgb),
        8 => u32::from_str_radix(h, 16).ok(),
        _ => None,
    }
}

fn resolve_color(v: Option<&AxmlValue>, arsc: Option<&ArscTable>) -> Option<u32> {
    match v? {
        AxmlValue::Int { value, .. } => Some(*value as u32),
        AxmlValue::Reference(id) | AxmlValue::Attribute(id) => {
            let table = arsc?;
            table
                .get_color(*id)
                .or_else(|| table.get_int(*id).map(|v| v as u32))
        }
        AxmlValue::String(s) => parse_hex_color(s),
        _ => None,
    }
}

fn stroke_quads(polys: &[SubPath], width: f32) -> Vec<SubPath> {
    let hw = width.max(0.7) * 0.5;
    let mut out = Vec::new();
    let mut push_seg = |x0: f32, y0: f32, x1: f32, y1: f32| {
        let dx = x1 - x0;
        let dy = y1 - y0;
        let len = dx.hypot(dy);
        if len < 1e-5 {
            return;
        }
        let nx = -(dy / len) * hw;
        let ny = (dx / len) * hw;
        out.push(SubPath {
            pts: vec![
                x0 + nx,
                y0 + ny,
                x1 + nx,
                y1 + ny,
                x1 - nx,
                y1 - ny,
                x0 - nx,
                y0 - ny,
            ],
            closed: true,
        });
    };

    for p in polys {
        let n = p.pts.len();
        if n < 4 {
            continue;
        }
        for i in (0..n - 2).step_by(2) {
            push_seg(p.pts[i], p.pts[i + 1], p.pts[i + 2], p.pts[i + 3]);
        }
        // 修复：仅当路径显式闭合 (Z/z) 时才连接首尾
        if p.closed && n >= 6 {
            push_seg(p.pts[n - 2], p.pts[n - 1], p.pts[0], p.pts[1]);
        }
    }
    out
}

fn render_vector_path(
    cv: &mut Canvas,
    node: &AxmlNode,
    mat: Mat,
    scale: f32,
    arsc: Option<&ArscTable>,
) {
    let Some(d) = node.attr_string("pathData") else {
        return;
    };
    let polys = transform_polys(&parse_path_data(&d), mat);
    if polys.is_empty() {
        return;
    }

    if let Some(fill_color) = resolve_color(node.get_attr("fillColor"), arsc) {
        let fill_alpha = node.attr_f64("fillAlpha").unwrap_or(1.0) as f32;
        let even_odd = node.attr_i64("fillType").unwrap_or(0) == 1;
        if fill_alpha > 0.0 && ((fill_color >> 24) & 0xff) != 0 {
            let mut cov = vec![0.0f32; cv.size * cv.size];
            fill_polygons(&polys, cv.size, even_odd, &mut cov);
            cv.composite_coverage(&cov, fill_color, fill_alpha);
        }
    }

    if let Some(stroke_color) = resolve_color(node.get_attr("strokeColor"), arsc) {
        let sw = node.attr_f64("strokeWidth").unwrap_or(0.0) as f32 * scale;
        let stroke_alpha = node.attr_f64("strokeAlpha").unwrap_or(1.0) as f32;
        if sw > 0.05 && stroke_alpha > 0.0 && ((stroke_color >> 24) & 0xff) != 0 {
            let quads = stroke_quads(&polys, sw);
            let mut cov = vec![0.0f32; cv.size * cv.size];
            fill_polygons(&quads, cv.size, false, &mut cov);
            cv.composite_coverage(&cov, stroke_color, stroke_alpha);
        }
    }
}

fn render_vector_group(
    cv: &mut Canvas,
    node: &AxmlNode,
    mat: Mat,
    scale: f32,
    arsc: Option<&ArscTable>,
    depth: usize,
) {
    if depth > 8 {
        return;
    }
    for child in &node.children {
        match child.name.as_str() {
            "path" => render_vector_path(cv, child, mat, scale, arsc),
            "group" => {
                let child_mat = mat_mul(mat, group_matrix(child));
                render_vector_group(cv, child, child_mat, scale, arsc, depth + 1);
            }
            _ => {}
        }
    }
}

fn render_vector(node: &AxmlNode, arsc: Option<&ArscTable>) -> Canvas {
    let mut cv = Canvas::new(ICON_SIZE);
    let vw = node.attr_f64("viewportWidth").unwrap_or(ICON_SIZE as f64) as f32;
    let vh = node.attr_f64("viewportHeight").unwrap_or(ICON_SIZE as f64) as f32;
    if !(vw > 0.0) || !(vh > 0.0) {
        return cv;
    }
    let s = ICON_SIZE as f32 / vw.max(vh);
    let tx = (ICON_SIZE as f32 - vw * s) * 0.5;
    let ty = (ICON_SIZE as f32 - vh * s) * 0.5;
    render_vector_group(&mut cv, node, [s, 0.0, 0.0, s, tx, ty], s, arsc, 0);
    cv
}

fn ellipse_poly(cx: f32, cy: f32, rx: f32, ry: f32, steps: usize) -> SubPath {
    let mut pts = Vec::with_capacity(steps * 2);
    for i in 0..steps {
        let t = (i as f32 / steps as f32) * 2.0 * PI;
        pts.push(cx + rx * t.cos());
        pts.push(cy + ry * t.sin());
    }
    SubPath { pts, closed: true }
}

fn render_shape(node: &AxmlNode, arsc: Option<&ArscTable>) -> Canvas {
    let mut cv = Canvas::new(ICON_SIZE);
    let s = ICON_SIZE as f32;
    let kind = node.attr_i64("shape").unwrap_or(0);
    let color = node
        .find_element("solid")
        .and_then(|el| resolve_color(el.get_attr("color"), arsc))
        .or_else(|| {
            node.find_element("gradient").and_then(|g| {
                resolve_color(g.get_attr("startColor"), arsc)
                    .or_else(|| resolve_color(g.get_attr("centerColor"), arsc))
                    .or_else(|| resolve_color(g.get_attr("endColor"), arsc))
            })
        });
    let Some(color) = color else {
        return cv;
    };

    let mut polys = Vec::new();
    match kind {
        1 => polys.push(ellipse_poly(s * 0.5, s * 0.5, s * 0.5, s * 0.5, 64)),
        2 => return cv,
        3 => {
            let thickness = node.attr_f64("thickness").unwrap_or((s * 0.1) as f64) as f32;
            let inner = (s * 0.5 - thickness.max(1.0)).max(1.0);
            polys.push(ellipse_poly(s * 0.5, s * 0.5, s * 0.5, s * 0.5, 64));
            let mut inner_p = ellipse_poly(s * 0.5, s * 0.5, inner, inner, 64);
            let mut rev = Vec::with_capacity(inner_p.pts.len());
            for pair in inner_p.pts.chunks_exact(2).rev() {
                rev.push(pair[0]);
                rev.push(pair[1]);
            }
            inner_p.pts = rev;
            polys.push(inner_p);
        }
        _ => polys.push(SubPath {
            pts: vec![0.0, 0.0, s, 0.0, s, s, 0.0, s],
            closed: true,
        }),
    }
    let mut cov = vec![0.0f32; ICON_SIZE * ICON_SIZE];
    fill_polygons(&polys, ICON_SIZE, false, &mut cov);
    cv.composite_coverage(&cov, color, 1.0);
    cv
}

/* ------------------------------ Drawable 递归解析 ------------------------------ */

enum IconSource {
    Raster(IconRgba),
    Canvas(Canvas),
}

impl IconSource {
    fn into_canvas(self) -> Canvas {
        match self {
            Self::Canvas(c) => c,
            Self::Raster(r) => Canvas::from_rgba(&r, ICON_SIZE),
        }
    }

    fn into_rgba(self) -> IconRgba {
        match self {
            Self::Raster(r) => r,
            Self::Canvas(c) => c.to_icon_rgba(),
        }
    }
}

pub(crate) fn is_image_path(p: &str) -> bool {
    let lower = p.to_ascii_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".webp")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
}

pub(crate) fn read_raster_icon(zip: &mut ZipReader, entry_path: &str) -> Option<IconRgba> {
    let name = entry_path.trim_start_matches('/').replace('\\', "/");
    if name.is_empty() || !is_image_path(&name) {
        return None;
    }
    let buf = zip.read_entry(&name).ok()?;
    if buf.is_empty() || buf.len() > MAX_ICON_BYTES {
        return None;
    }
    let dyn_img = image::load_from_memory(&buf).ok()?;
    // 过大的图标直接缩放至 ICON_SIZE，节省 GPU 纹理显存
    let rgba = if dyn_img.width() > ICON_SIZE as u32 || dyn_img.height() > ICON_SIZE as u32 {
        dyn_img
            .resize(
                ICON_SIZE as u32,
                ICON_SIZE as u32,
                image::imageops::FilterType::Triangle,
            )
            .to_rgba8()
    } else {
        dyn_img.to_rgba8()
    };
    Some(IconRgba {
        width: rgba.width(),
        height: rgba.height(),
        pixels: rgba.into_raw(),
    })
}

fn load_drawable_by_id(
    zip: &mut ZipReader,
    arsc: Option<&ArscTable>,
    id: u32,
    depth: usize,
) -> Option<IconSource> {
    let table = arsc?;
    if id == 0 || depth > MAX_DRAWABLE_DEPTH {
        return None;
    }
    let candidates = table.get_string_candidates(id);
    let mut xmls = Vec::new();
    for c in candidates {
        if is_image_path(&c) {
            if let Some(rgba) = read_raster_icon(zip, &c) {
                return Some(IconSource::Raster(rgba));
            }
        } else if c.to_ascii_lowercase().ends_with(".xml") {
            xmls.push(c);
        }
    }
    for x in xmls {
        if let Some(src) = load_drawable_path(zip, arsc, &x, depth + 1) {
            return Some(src);
        }
    }
    if let Some(color) = table.get_color(id) {
        if ((color >> 24) & 0xff) != 0 {
            let mut cv = Canvas::new(ICON_SIZE);
            cv.fill_solid(color);
            return Some(IconSource::Canvas(cv));
        }
    }
    None
}

fn load_drawable_path(
    zip: &mut ZipReader,
    arsc: Option<&ArscTable>,
    entry_path: &str,
    depth: usize,
) -> Option<IconSource> {
    if depth > MAX_DRAWABLE_DEPTH {
        return None;
    }
    let buf = zip.read_entry(entry_path).ok()?;
    let root = parse_axml(&buf).ok()?;
    render_drawable_node(zip, arsc, &root, depth)
}

fn load_drawable_from_element(
    zip: &mut ZipReader,
    arsc: Option<&ArscTable>,
    el: &AxmlNode,
    depth: usize,
) -> Option<IconSource> {
    if depth > MAX_DRAWABLE_DEPTH {
        return None;
    }
    if let Some(id) = el.attr_ref_id("drawable").or_else(|| el.attr_ref_id("src")) {
        if id != 0 {
            if let Some(src) = load_drawable_by_id(zip, arsc, id, depth) {
                return Some(src);
            }
        }
    }
    for child in &el.children {
        if let Some(src) = render_drawable_node(zip, arsc, child, depth + 1) {
            return Some(src);
        }
    }
    None
}

fn render_drawable_node(
    zip: &mut ZipReader,
    arsc: Option<&ArscTable>,
    node: &AxmlNode,
    depth: usize,
) -> Option<IconSource> {
    if depth > MAX_DRAWABLE_DEPTH {
        return None;
    }
    match node.name.as_str() {
        "vector" => Some(IconSource::Canvas(render_vector(node, arsc))),
        "shape" => Some(IconSource::Canvas(render_shape(node, arsc))),
        "layer-list" => {
            let mut base = Canvas::new(ICON_SIZE);
            let mut painted = false;
            for item in &node.children {
                let src = if item.name == "item" {
                    load_drawable_from_element(zip, arsc, item, depth + 1)
                } else {
                    render_drawable_node(zip, arsc, item, depth + 1)
                };
                if let Some(src) = src {
                    base.composite_canvas(&src.into_canvas());
                    painted = true;
                }
            }
            painted.then_some(IconSource::Canvas(base))
        }
        "adaptive-icon" => {
            // 修复：支持位图与矢量图层混合叠加，不再丢弃位图背景或前景
            let mut base = Canvas::new(ICON_SIZE);
            let mut painted = false;
            for tag in ["background", "foreground"] {
                if let Some(el) = node.find_element(tag) {
                    if let Some(src) = load_drawable_from_element(zip, arsc, el, depth + 1) {
                        base.composite_canvas(&src.into_canvas());
                        painted = true;
                    }
                }
            }
            painted.then_some(IconSource::Canvas(base))
        }
        "bitmap" | "inset" | "clip-path" | "scale" | "rotate" | "selector" | "ripple"
        | "animated-selector" | "animated-vector" | "transition" => {
            load_drawable_from_element(zip, arsc, node, depth + 1)
        }
        _ => {
            let id = node
                .attr_ref_id("drawable")
                .or_else(|| node.attr_ref_id("src"))?;
            if id != 0 {
                load_drawable_by_id(zip, arsc, id, depth + 1)
            } else {
                None
            }
        }
    }
}

pub(crate) fn resolve_icon_value(
    zip: &mut ZipReader,
    arsc: Option<&ArscTable>,
    value: Option<&AxmlValue>,
) -> Option<IconRgba> {
    let val = value?;
    if let AxmlValue::String(s) = val {
        if let Some(rgba) = read_raster_icon(zip, s) {
            return Some(rgba);
        }
        if s.to_ascii_lowercase().ends_with(".xml") {
            return load_drawable_path(zip, arsc, s, 1).map(IconSource::into_rgba);
        }
        return None;
    }
    let id = val.as_ref_id()?;
    if id == 0 {
        return None;
    }
    load_drawable_by_id(zip, arsc, id, 0).map(IconSource::into_rgba)
}

pub(crate) fn render_drawable_file_to_rgba(
    zip: &mut ZipReader,
    arsc: Option<&ArscTable>,
    entry_path: &str,
) -> Option<IconRgba> {
    load_drawable_path(zip, arsc, entry_path, 1).map(IconSource::into_rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_arc_flags_parse_correctly() {
        let subs = parse_path_data("M0,0 a10,10 0 0110,10 L0,10 Z");
        assert_eq!(subs.len(), 1);
        assert!(subs[0].closed);
        assert!(subs[0].pts.len() >= 12);
    }

    #[test]
    fn transparent_fill_color_stays_transparent() {
        let mut cv = Canvas::new(16);
        let cov = vec![1.0; 16 * 16];
        cv.composite_coverage(&cov, 0x0000_0000, 1.0);
        assert!(cv.a.iter().all(|&a| a == 0.0));
    }

    #[test]
    fn open_path_stroke_does_not_close_loop() {
        let subs = parse_path_data("M0,0 L10,0 L10,10");
        assert_eq!(subs.len(), 1);
        assert!(!subs[0].closed);
        let quads = stroke_quads(&subs, 2.0);
        // 3 points => 2 segments (not 3!)
        assert_eq!(quads.len(), 2);
    }
}
