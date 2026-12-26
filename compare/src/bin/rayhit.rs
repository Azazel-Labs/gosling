use compare::*;

const N: usize = 2000003;
const BOUND: f32 = 10.0;

struct Ray {
    org: Vec3,
    dir: Vec3,
}
struct Sphere {
    center: Vec3,
    radius: f32,
}
#[derive(Clone, Copy)]
struct Hit {
    t: f32,
    id: Option<u32>,
}
const MISS: Hit = Hit { t: 1.0e30, id: None };

fn trace(ray: &Ray, spheres: &[Sphere]) -> Hit {
    let b = ray.org.dot(ray.dir);
    let c = ray.org.dot(ray.org) - BOUND * BOUND;
    if b * b - c < 0.0 {
        return MISS;
    }
    let mut best = MISS;
    for (k, s) in spheres.iter().enumerate() {
        let oc = ray.org - s.center;
        let b = oc.dot(ray.dir);
        let c = oc.dot(oc) - s.radius * s.radius;
        let disc = b * b - c;
        if disc < 0.0 {
            continue;
        }
        let t = -b - disc.sqrt();
        if t > 0.0 && t < best.t {
            best = Hit { t, id: Some(k as u32) };
        }
    }
    best
}

fn main() {
    let mut rng = Rng::new();
    let spheres: Vec<Sphere> = (0..32)
        .map(|_| Sphere {
            center: vec3(10.0 * rng.f32() - 5.0, 10.0 * rng.f32() - 5.0, 10.0 * rng.f32() - 5.0),
            radius: 0.25 + 0.75 * rng.f32(),
        })
        .collect();
    let rays: Vec<Ray> = (0..N)
        .map(|_| {
            let o = vec3(2.0 * rng.f32() - 1.0, 2.0 * rng.f32() - 1.0, 2.0 * rng.f32() - 1.0).normalize();
            let org = o * 20.0;
            let target = vec3(24.0 * rng.f32() - 12.0, 24.0 * rng.f32() - 12.0, 24.0 * rng.f32() - 12.0);
            Ray { org, dir: (target - org).normalize() }
        })
        .collect();
    let hits = best_of(
        || vec![MISS; N],
        |hits| hits.iter_mut().zip(&rays).for_each(|(h, r)| *h = trace(r, &spheres)),
    );
    checksum(hits.iter().flat_map(|h| [h.t.to_bits(), h.id.unwrap_or(u32::MAX)]));
}
