use compare::*;

const N: usize = 1800003;

fn branchy(x: f32, seed: i32) -> f32 {
    if x < 0.25 {
        x * x
    } else if x < 0.5 {
        let y = 1.0 - x;
        if seed & 1 == 0 {
            y * 2.0
        } else if seed % 3 == 0 {
            -y
        } else {
            y
        }
    } else if x < 0.75 {
        // The square root of a by Newton's method.
        let a = x * 64.0 + 1.0;
        let mut g = a;
        let mut n = 0;
        while n < 30 {
            let next = 0.5 * (g + a / g);
            if next == g {
                break;
            }
            g = next;
            n += 1;
        }
        g + n as f32
    } else {
        // Collatz.
        let mut c = seed;
        let mut steps = 0;
        while c != 1 && steps < 300 {
            c = if c % 2 == 0 { c / 2 } else { 3 * c + 1 };
            steps += 1;
        }
        steps as f32
    }
}

fn main() {
    let mut rng = Rng::new();
    let mut level = 0.0;
    let (xs, seeds): (Vec<f32>, Vec<i32>) = (0..N)
        .map(|i| {
            if i % 256 == 0 {
                level = rng.f32();
            }
            (level + 0.0625 * rng.f32(), ((rng.next() >> 40) % 99999 + 1) as i32)
        })
        .unzip();
    let out = best_of(
        || vec![0.0; N],
        |out| {
            for ((out, &x), &seed) in out.iter_mut().zip(&xs).zip(&seeds) {
                *out = branchy(x, seed);
            }
        },
    );
    checksum(out.iter().map(|v| v.to_bits()));
}
