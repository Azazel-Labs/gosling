//! What the kernels share: the inputs' random numbers, a small vector type, timing and a checksum.
use std::ops::{Add, Div, Mul, Sub};
use std::time::Instant;

pub struct Rng(u64);
impl Rng {
    pub fn new() -> Self {
        Rng(88172645463325252)
    }
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// 0.0..1.0
    pub fn f32(&mut self) -> f32 {
        (self.next() >> 40) as f32 / 16777216.0
    }
}
impl Default for Rng {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}
pub const fn vec3(x: f32, y: f32, z: f32) -> Vec3 {
    Vec3 { x, y, z }
}
impl Vec3 {
    pub fn dot(self, o: Vec3) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }
    pub fn cross(self, o: Vec3) -> Vec3 {
        vec3(self.y * o.z - self.z * o.y, self.z * o.x - self.x * o.z, self.x * o.y - self.y * o.x)
    }
    pub fn length(self) -> f32 {
        self.dot(self).sqrt()
    }
    pub fn normalize(self) -> Vec3 {
        self / self.length()
    }
}
impl Add for Vec3 {
    type Output = Vec3;
    fn add(self, o: Vec3) -> Vec3 {
        vec3(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}
impl Sub for Vec3 {
    type Output = Vec3;
    fn sub(self, o: Vec3) -> Vec3 {
        vec3(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}
impl Mul<f32> for Vec3 {
    type Output = Vec3;
    fn mul(self, k: f32) -> Vec3 {
        vec3(self.x * k, self.y * k, self.z * k)
    }
}
impl Div<f32> for Vec3 {
    type Output = Vec3;
    fn div(self, k: f32) -> Vec3 {
        vec3(self.x / k, self.y / k, self.z / k)
    }
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub fn exp_approx(x: f32) -> f32 {
    let y = x / 256.0;
    let p = 1.0 + y * (1.0 + y * (0.5 + y * (0.16666667 + y * (0.041666668 + y * 0.008333334))));
    (0..8).fold(p, |p, _| p * p)
}

/// The fastest of the runs, each after its own `setup`; the last one's result.
pub fn best_of<T>(mut setup: impl FnMut() -> T, mut run: impl FnMut(&mut T)) -> T {
    let reps = std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(15);
    let mut best = f64::INFINITY;
    let mut state = setup();
    for rep in 0..reps {
        if rep > 0 {
            state = setup();
        }
        let start = Instant::now();
        run(&mut state);
        best = best.min(start.elapsed().as_secs_f64() * 1e3);
    }
    println!("time_ms {best:.3}");
    state
}

/// FNV-1a over the output's bytes, as Goose's versions print.
pub fn checksum(words: impl IntoIterator<Item = u32>) {
    let h = words
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .fold(14695981039346656037u64, |h, b| (h ^ b as u64).wrapping_mul(1099511628211));
    println!("checksum {h:016x}");
}
