use compare::*;
use std::f32::consts::PI;

const W: usize = 256;
const H: usize = 256;
const NSUB: usize = 2;
const NAO: usize = 8;

struct Ray {
    org: Vec3,
    dir: Vec3,
}
struct Hit {
    t: f32,
    p: Vec3,
    n: Vec3,
}
struct Sphere {
    center: Vec3,
    radius: f32,
}
struct Plane {
    p: Vec3,
    n: Vec3,
}

const SPHERES: [Sphere; 3] = [
    Sphere { center: vec3(-2.0, 0.0, -3.5), radius: 0.5 },
    Sphere { center: vec3(-0.5, 0.0, -3.0), radius: 0.5 },
    Sphere { center: vec3(1.0, 0.0, -2.2), radius: 0.5 },
];
const PLANE: Plane = Plane { p: vec3(0.0, -0.5, 0.0), n: vec3(0.0, 1.0, 0.0) };

fn sin_approx(a: f32) -> f32 {
    let a2 = a * a;
    a * (1.0 + a2 * (-0.16666667 + a2 * (0.008333334 + a2 * (-0.0001984127 + a2 * (2.7557319e-06
        + a2 * (-2.5052108e-08 + a2 * (1.6059044e-10 + a2 * -7.6471636e-13)))))))
}

fn cos_approx(a: f32) -> f32 {
    let a2 = a * a;
    1.0 + a2 * (-0.5 + a2 * (0.041666668 + a2 * (-0.0013888889 + a2 * (2.4801588e-05
        + a2 * (-2.755732e-07 + a2 * (2.0876756e-09 + a2 * (-1.1470745e-11 + a2 * 4.7794773e-14)))))))
}

struct Rand(u32);
impl Rand {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 / 16777216.0
    }
}

impl Sphere {
    fn hit(&self, ray: &Ray, before: f32) -> Option<Hit> {
        let rs = ray.org - self.center;
        let b = rs.dot(ray.dir);
        let c = rs.dot(rs) - self.radius * self.radius;
        let d = b * b - c;
        if d <= 0.0 {
            return None;
        }
        let t = -b - d.sqrt();
        (t > 0.0 && t < before).then(|| {
            let p = ray.org + ray.dir * t;
            Hit { t, p, n: (p - self.center).normalize() }
        })
    }
}

impl Plane {
    fn hit(&self, ray: &Ray, before: f32) -> Option<Hit> {
        let d = -self.p.dot(self.n);
        let v = ray.dir.dot(self.n);
        if v.abs() < 1.0e-17 {
            return None;
        }
        let t = -(ray.org.dot(self.n) + d) / v;
        (t > 0.0 && t < before).then(|| Hit { t, p: ray.org + ray.dir * t, n: self.n })
    }
}

fn first_hit(ray: &Ray) -> Option<Hit> {
    let mut best: Option<Hit> = None;
    let before = |h: &Option<Hit>| h.as_ref().map_or(1.0e17, |h| h.t);
    for s in &SPHERES {
        best = s.hit(ray, before(&best)).or(best);
    }
    PLANE.hit(ray, before(&best)).or(best)
}

fn ortho_basis(n: Vec3) -> (Vec3, Vec3, Vec3) {
    let small = |v: f32| v < 0.6 && v > -0.6;
    let b1 = if small(n.x) {
        vec3(1.0, 0.0, 0.0)
    } else if small(n.y) {
        vec3(0.0, 1.0, 0.0)
    } else if small(n.z) {
        vec3(0.0, 0.0, 1.0)
    } else {
        vec3(1.0, 0.0, 0.0)
    };
    let b0 = b1.cross(n).normalize();
    (b0, n.cross(b0).normalize(), n)
}

fn ambient_occlusion(hit: &Hit, rng: &mut Rand) -> f32 {
    let org = hit.p + hit.n * 0.0001;
    let (b0, b1, b2) = ortho_basis(hit.n);
    let mut occluded = 0;
    for _ in 0..NAO * NAO {
        let theta = rng.next().sqrt();
        let phi = PI * (2.0 * rng.next() - 1.0);
        let x = cos_approx(phi) * theta;
        let y = sin_approx(phi) * theta;
        let z = (1.0 - theta * theta).sqrt();
        if first_hit(&Ray { org, dir: b0 * x + b1 * y + b2 * z }).is_some() {
            occluded += 1;
        }
    }
    (NAO * NAO - occluded) as f32 / (NAO * NAO) as f32
}

fn pixel(x: usize, y: usize) -> f32 {
    let mut rng = Rand(((y * W + x) as u32).wrapping_mul(2654435761) | 1);
    let (w, h, inv) = (W as f32, H as f32, 1.0 / NSUB as f32);
    let mut sum = 0.0;
    for u in 0..NSUB {
        for v in 0..NSUB {
            let px = (x as f32 + u as f32 * inv - w / 2.0) / (w / 2.0);
            let py = -(y as f32 + v as f32 * inv - h / 2.0) / (h / 2.0);
            let ray = Ray { org: Vec3::default(), dir: vec3(px, py, -1.0).normalize() };
            if let Some(hit) = first_hit(&ray) {
                sum += ambient_occlusion(&hit, &mut rng);
            }
        }
    }
    sum * (inv * inv)
}

fn main() {
    let img = best_of(
        || vec![0.0; W * H],
        |img| {
            for (y, row) in img.chunks_exact_mut(W).enumerate() {
                for (x, px) in row.iter_mut().enumerate() {
                    *px = pixel(x, y);
                }
            }
        },
    );
    checksum(img.iter().map(|v| v.to_bits()));
}
