//! Online radiance regression for rough surface continuations.
//! Each spatial cell trains a small ReLU network on full path suffixes.
use super::V3;
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    sync::Mutex,
};

const SLOTS: usize = 2048;
const INPUTS: usize = 14;
const HIDDEN: usize = 12;
const OUTPUTS: usize = 6;
const WARMUP: u32 = 128;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Key {
    cell: [i32; 3],
    material: usize,
    limits: [u32; 3],
}

pub(super) struct Query {
    key: Key,
    slot: usize,
    input: [f32; INPUTS],
}

impl Query {
    pub(super) fn new(
        position: V3,
        normal: V3,
        outgoing: V3,
        base: V3,
        roughness: f32,
        material: usize,
        limits: [u32; 3],
    ) -> Self {
        let grid = position.map(|v| v * 8.);
        let cell = grid.map(|v| v.floor() as i32);
        let local = std::array::from_fn::<_, 3, _>(|i| 2. * (grid[i] - cell[i] as f32) - 1.);
        let key = Key {
            cell,
            material,
            limits,
        };
        let mut hash = DefaultHasher::new();
        key.hash(&mut hash);
        let [x, y, z] = local;
        let [nx, ny, nz] = normal;
        let [dx, dy, dz] = outgoing;
        let [r, g, b] = base;
        Self {
            key,
            slot: hash.finish() as usize % SLOTS,
            input: [x, y, z, nx, ny, nz, dx, dy, dz, r, g, b, roughness, 1.]
                .map(|v| v.clamp(-1., 1.)),
        }
    }
}

pub(super) struct Cache(Vec<Mutex<Option<Box<Model>>>>);

impl Cache {
    pub(super) fn new() -> Self {
        Self((0..SLOTS).map(|_| Mutex::new(None)).collect())
    }

    pub(super) fn predict(&self, query: &Query) -> Option<[f32; OUTPUTS]> {
        let slot = self.0[query.slot].lock().unwrap();
        let model = slot.as_ref()?;
        (model.key == query.key && model.samples >= WARMUP)
            .then(|| model.evaluate(&query.input).1.map(|v| v.max(0.)))
    }

    pub(super) fn train(&self, query: &Query, target: [f32; OUTPUTS]) {
        if !target.iter().chain(&query.input).all(|v| v.is_finite()) {
            return;
        }
        let mut slot = self.0[query.slot].lock().unwrap();
        if slot.as_ref().is_none_or(|model| model.key != query.key) {
            *slot = Some(Box::new(Model::new(query.key)));
        }
        slot.as_mut().unwrap().train(&query.input, target);
    }
}

struct Model {
    key: Key,
    samples: u32,
    hidden: [[f32; INPUTS]; HIDDEN],
    output: [[f32; HIDDEN]; OUTPUTS],
}

fn dot<const N: usize>(a: &[f32; N], b: &[f32; N]) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

impl Model {
    fn new(key: Key) -> Self {
        let mut rng = super::Rng::new(0, 0);
        Self {
            key,
            samples: 0,
            hidden: std::array::from_fn(|_| std::array::from_fn(|_| (rng.next() - 0.5) * 0.4)),
            output: [[0.; HIDDEN]; OUTPUTS],
        }
    }

    fn evaluate(&self, input: &[f32; INPUTS]) -> ([f32; HIDDEN], [f32; OUTPUTS]) {
        let mut hidden = self.hidden.each_ref().map(|row| dot(row, input).max(0.));
        hidden[HIDDEN - 1] = 1.; // Output bias.
        let output = self.output.each_ref().map(|row| dot(row, &hidden));
        (hidden, output)
    }

    fn train(&mut self, input: &[f32; INPUTS], target: [f32; OUTPUTS]) {
        let (hidden, predicted) = self.evaluate(input);
        let loss_gradient: [f32; OUTPUTS] =
            std::array::from_fn(|i| predicted[i] - target[i].clamp(0., 64.));
        let rate = 0.035 / (1. + self.samples as f32 / 512.).sqrt();
        let output_rate = rate / dot(&hidden, &hidden).max(1.);
        for (i, weights) in self.hidden.iter_mut().take(HIDDEN - 1).enumerate() {
            if hidden[i] > 0. {
                let gradient: f32 = self
                    .output
                    .iter()
                    .zip(loss_gradient)
                    .map(|(row, gradient)| row[i] * gradient)
                    .sum();
                for (weight, value) in weights.iter_mut().zip(input) {
                    *weight -= rate * 0.1 * gradient.clamp(-4., 4.) * value;
                }
            }
        }
        for (row, gradient) in self.output.iter_mut().zip(loss_gradient) {
            for (weight, activation) in row.iter_mut().zip(hidden) {
                *weight -= output_rate * gradient * activation;
            }
        }
        self.samples = self.samples.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neural_cache_learns_reflected_and_transmitted_radiance() {
        let query = |material, limits| {
            Query::new(
                [0.; 3],
                [0., 1., 0.],
                [0., 1., 0.],
                [0.5; 3],
                0.8,
                material,
                limits,
            )
        };
        let cache = Cache::new();
        let surface = query(0, [2; 3]);
        let target = [0.8, 0.4, 0.2, 0.1, 0.05, 0.];
        for _ in 0..WARMUP - 1 {
            cache.train(&surface, target);
        }
        assert!(cache.predict(&surface).is_none());
        cache.train(&surface, target);
        for (estimate, expected) in cache.predict(&surface).unwrap().into_iter().zip(target) {
            assert!((estimate - expected).abs() < 0.03);
        }
        assert!(cache.predict(&query(1, [2; 3])).is_none());
        assert!(cache.predict(&query(0, [1; 3])).is_none());
    }
}
