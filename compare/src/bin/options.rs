use compare::*;

const N: usize = 2000003;
const NB: usize = 65536;
const STEPS: usize = 64;

struct Opt {
    s: f32,
    x: f32,
    t: f32,
    r: f32,
    v: f32,
}

fn log_approx(x: f32) -> f32 {
    let z = (x - 1.0) / (x + 1.0);
    let z2 = z * z;
    2.0 * z * (1.0 + z2 * (0.33333334 + z2 * (0.2 + z2 * (0.14285715 + z2 * (0.11111111
        + z2 * (0.09090909 + z2 * (0.07692308 + z2 * 0.06666667)))))))
}

fn cnd(x: f32) -> f32 {
    let l = x.abs();
    let k = 1.0 / (1.0 + 0.2316419 * l);
    let k2 = k * k;
    let k3 = k2 * k;
    let k4 = k2 * k2;
    let k5 = k3 * k2;
    let w = 0.31938154 * k - 0.35656378 * k2 + 1.7814779 * k3 + -1.8212559 * k4 + 1.3302745 * k5;
    let w = w * (0.3989423 * exp_approx(-l * l * 0.5));
    if x > 0.0 { 1.0 - w } else { w }
}

fn black_scholes(&Opt { s, x, t, r, v }: &Opt) -> f32 {
    let d1 = (log_approx(s / x) + (r + v * v * 0.5) * t) / (v * t.sqrt());
    let d2 = d1 - v * t.sqrt();
    s * cnd(d1) - x * exp_approx(-r * t) * cnd(d2)
}

fn binomial_put(&Opt { s, x, t, r, v }: &Opt) -> f32 {
    let dt = t / STEPS as f32;
    let u = exp_approx(v * dt.sqrt());
    let d = 1.0 / u;
    let disc = exp_approx(r * dt);
    let pu = (disc - d) / (u - d);
    let mut upow = (0..STEPS).fold(1.0, |p, _| p * d);
    let mut vals = [0.0f32; STEPS];
    for val in &mut vals {
        *val = (x - s * upow).max(0.0);
        upow *= u * u;
    }
    for j in (0..STEPS).rev() {
        for k in 0..j {
            vals[k] = ((1.0 - pu) * vals[k] + pu * vals[k + 1]) / disc;
        }
    }
    vals[0]
}

fn main() {
    let mut rng = Rng::new();
    let options: Vec<Opt> = (0..N)
        .map(|_| Opt {
            s: 80.0 + 40.0 * rng.f32(),
            x: 80.0 + 40.0 * rng.f32(),
            t: 0.25 + 2.0 * rng.f32(),
            r: 0.01 + 0.05 * rng.f32(),
            v: 0.1 + 0.4 * rng.f32(),
        })
        .collect();
    let (bs, bin) = best_of(
        || (vec![0.0; N], vec![0.0; NB]),
        |(bs, bin)| {
            bs.iter_mut().zip(&options).for_each(|(out, o)| *out = black_scholes(o));
            bin.iter_mut().zip(&options).for_each(|(out, o)| *out = binomial_put(o));
        },
    );
    checksum(bs.iter().chain(&bin).map(|v| v.to_bits()));
}
