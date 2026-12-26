use compare::*;

const W: usize = 2000;
const H: usize = 2000;
const PASSES: usize = 40;

fn blur(src: &[f32], dst: &mut [f32]) {
    for y in 1..H - 1 {
        let a = &src[(y - 1) * W..y * W];
        let b = &src[y * W..(y + 1) * W];
        let c = &src[(y + 1) * W..(y + 2) * W];
        let d = &mut dst[y * W..(y + 1) * W];
        for (((d, a), b), c) in d[1..].iter_mut().zip(a.windows(3)).zip(b.windows(3)).zip(c.windows(3)) {
            *d = (a[0] + 2.0 * a[1] + a[2] + 2.0 * b[0] + 4.0 * b[1] + 2.0 * b[2] + c[0] + 2.0 * c[1] + c[2]) / 16.0;
        }
    }
}

fn main() {
    let mut rng = Rng::new();
    let input: Vec<f32> = (0..W * H).map(|_| rng.f32()).collect();
    let (a, _) = best_of(
        || (input.clone(), input.clone()),
        |(a, b)| {
            for _ in 0..PASSES / 2 {
                blur(a, b);
                blur(b, a);
            }
        },
    );
    checksum(a.iter().map(|v| v.to_bits()));
}
