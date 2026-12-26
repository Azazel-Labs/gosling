use compare::*;

const W: usize = 1021;
const H: usize = 768;
const MAX_ITER: i32 = 256;

fn escape(cx: f32, cy: f32) -> i32 {
    let (mut zr, mut zi) = (cx, cy);
    let mut k = 0;
    while k < MAX_ITER && zr * zr + zi * zi <= 4.0 {
        (zr, zi) = (zr * zr - zi * zi + cx, 2.0 * zr * zi + cy);
        k += 1;
    }
    k
}

fn mandelbrot(out: &mut [i32]) {
    let (dx, dy) = (3.0 / W as f32, 2.0 / H as f32);
    for (j, row) in out.chunks_exact_mut(W).enumerate() {
        let cy = -1.0 + j as f32 * dy;
        for (i, px) in row.iter_mut().enumerate() {
            *px = escape(-2.0 + i as f32 * dx, cy);
        }
    }
}

fn main() {
    let out = best_of(|| vec![0; W * H], |out| mandelbrot(out));
    checksum(out.iter().map(|&k| k as u32));
}
