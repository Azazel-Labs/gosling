use compare::*;

const W: usize = 224;
const H: usize = 224;
const N: usize = 64;

const PMIN: Vec3 = vec3(0.25, -0.25, 0.25);
const PMAX: Vec3 = vec3(1.75, 2.25, 1.75);
const LIGHT: Vec3 = vec3(-1.0, 4.0, 1.5);
const EYE: Vec3 = vec3(1.0, 1.0, -3.0);

const STEP: f32 = 0.03125;
const SHADOW_STEP: f32 = 0.25;
const LE: f32 = 0.25;
const SIGMA_A: f32 = 10.0;
const SIGMA_S: f32 = 10.0;
const LIGHT_POWER: f32 = 40.0;

struct Ray {
    org: Vec3,
    dir: Vec3,
}

/// Where the ray is inside the volume.
fn intersect_box(ray: &Ray) -> Option<(f32, f32)> {
    let slab = |o: f32, d: f32, lo: f32, hi: f32| {
        let (a, b) = ((lo - o) / d, (hi - o) / d);
        if a > b { (b, a) } else { (a, b) }
    };
    let x = slab(ray.org.x, ray.dir.x, PMIN.x, PMAX.x);
    let y = slab(ray.org.y, ray.dir.y, PMIN.y, PMAX.y);
    let z = slab(ray.org.z, ray.dir.z, PMIN.z, PMAX.z);
    let near = x.0.max(y.0).max(z.0);
    let far = x.1.min(y.1).min(z.1);
    (near <= far).then_some((near.max(0.0), far))
}

struct Grid(Vec<f32>);

impl Grid {
    fn voxel(&self, x: i64, y: i64, z: i64) -> f32 {
        let c = |v: i64| v.clamp(0, N as i64 - 1) as usize;
        self.0[c(z) * N * N + c(y) * N + c(x)]
    }

    fn density(&self, p: Vec3) -> f32 {
        if p.x < PMIN.x || p.y < PMIN.y || p.z < PMIN.z || p.x > PMAX.x || p.y > PMAX.y || p.z > PMAX.z {
            return 0.0;
        }
        let at = |p: f32, lo: f32, hi: f32| {
            let v = (p - lo) / (hi - lo) * N as f32 - 0.5;
            let i = v as i64;
            (i, v - i as f32)
        };
        let (ix, dx) = at(p.x, PMIN.x, PMAX.x);
        let (iy, dy) = at(p.y, PMIN.y, PMAX.y);
        let (iz, dz) = at(p.z, PMIN.z, PMAX.z);
        let edge = |j, k| lerp(self.voxel(ix, iy + j, iz + k), self.voxel(ix + 1, iy + j, iz + k), dx);
        let face = |k| lerp(edge(0, k), edge(1, k), dy);
        lerp(face(0), face(1), dz)
    }

    fn transmittance(&self, from: Vec3, to: Vec3) -> f32 {
        let ray = Ray { org: to, dir: from - to };
        let Some((t0, t1)) = intersect_box(&ray) else { return 1.0 };
        let step_t = SHADOW_STEP / ray.dir.length();
        let mut t = t0;
        let mut pos = ray.org + ray.dir * t0;
        let mut tau = 0.0;
        while t < t1 {
            tau += SHADOW_STEP * (SIGMA_A + SIGMA_S) * self.density(pos);
            pos = pos + ray.dir * step_t;
            t += step_t;
        }
        exp_approx(-tau)
    }

    fn raymarch(&self, ray: &Ray) -> f32 {
        let Some((t0, t1)) = intersect_box(ray) else { return 0.0 };
        let step_t = STEP / ray.dir.length();
        let mut t = t0;
        let mut pos = ray.org + ray.dir * t0;
        let (mut tau, mut radiance) = (0.0, 0.0);
        while t < t1 {
            let d = self.density(pos);
            let atten = exp_approx(-tau);
            if atten < 0.005 {
                break;
            }
            let to_light = LIGHT - pos;
            let li = LIGHT_POWER / to_light.dot(to_light) * self.transmittance(LIGHT, pos);
            radiance += STEP * atten * d * SIGMA_S * (li + LE);
            tau += STEP * (SIGMA_A + SIGMA_S) * d;
            pos = pos + ray.dir * step_t;
            t += step_t;
        }
        radiance
    }
}

fn main() {
    let mut rng = Rng::new();
    let mut grid = Vec::with_capacity(N * N * N);
    let c = |v: usize| (v as f32 - 32.0) / 32.0;
    for z in 0..N {
        for y in 0..N {
            for x in 0..N {
                let base = (1.0 - (c(x) * c(x) + c(y) * c(y) + c(z) * c(z))).max(0.0);
                grid.push(base * (0.5 + rng.f32()));
            }
        }
    }
    let grid = Grid(grid);
    let img = best_of(
        || vec![0.0; W * H],
        |img| {
            let (w, h) = (W as f32, H as f32);
            for (y, row) in img.chunks_exact_mut(W).enumerate() {
                for (x, px) in row.iter_mut().enumerate() {
                    let dir = vec3(
                        (x as f32 + 0.5 - w / 2.0) * (0.5 / w),
                        -(y as f32 + 0.5 - h / 2.0) * (0.5 / h),
                        1.0,
                    );
                    *px = grid.raymarch(&Ray { org: EYE, dir });
                }
            }
        },
    );
    checksum(img.iter().map(|v| v.to_bits()));
}
