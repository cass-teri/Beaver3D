use super::{Surface, V3};

#[derive(Clone, Copy)]
pub(super) struct Medium {
    material: usize,
    priority: i32,
    pub ior: f32,
    pub absorption: V3,
    pub scattering: V3,
    pub anisotropy: f32,
}

#[derive(Clone, Copy)]
pub(super) struct Media {
    entries: [Option<Medium>; 8],
    count: usize,
    prioritized: bool,
}

impl Medium {
    pub fn material(&self) -> usize {
        self.material
    }
}

impl Media {
    pub fn new(prioritized: bool) -> Self {
        Self {
            entries: [None; 8],
            count: 0,
            prioritized,
        }
    }

    pub fn active(&self) -> Option<Medium> {
        self.count.checked_sub(1).and_then(|i| self.entries[i])
    }

    pub fn refresh(&mut self, surface: &Surface, material: usize) {
        if let Some(index) = self.count.checked_sub(1)
            && let Some(active) = &mut self.entries[index]
            && active.material == material
        {
            active.absorption = surface.absorption;
            active.scattering = surface.scattering;
            active.anisotropy = surface.scattering_anisotropy;
        }
    }

    // Prepare the stack on the far side of the interface. Reflections retain
    // the original stack and inactive dielectric boundaries pass straight through.
    pub fn crossing(
        &self,
        surface: &Surface,
        material: usize,
        priority: i32,
    ) -> Option<(Self, f32, bool)> {
        let active = self.active();
        let current_ior = active.map_or(if surface.front { 1. } else { surface.ior }, |m| m.ior);
        let mut next = *self;
        if surface.layers.thin {
            let target_ior = if surface.front {
                surface.ior
            } else {
                self.count
                    .checked_sub(2)
                    .and_then(|i| self.entries[i])
                    .map_or(1., |m| m.ior)
            };
            return Some((next, target_ior / current_ior, false));
        }
        let mut inactive = false;
        if surface.front {
            if next.count == next.entries.len() {
                return None;
            }
            let index = if self.prioritized {
                self.entries[..self.count]
                    .partition_point(|entry| entry.unwrap().priority <= priority)
            } else {
                self.count
            };
            inactive = index < self.count;
            next.entries.copy_within(index..self.count, index + 1);
            next.entries[index] = Some(Medium {
                material,
                priority,
                ior: surface.ior,
                absorption: surface.absorption,
                scattering: surface.scattering,
                anisotropy: surface.scattering_anisotropy,
            });
            next.count += 1;
        } else {
            let index = if self.prioritized {
                self.entries[..self.count]
                    .iter()
                    .rposition(|entry| entry.unwrap().material == material)
            } else {
                self.count.checked_sub(1)
            };
            if let Some(index) = index {
                inactive = index + 1 < self.count;
                next.entries.copy_within(index + 1..self.count, index);
                next.count -= 1;
                next.entries[next.count] = None;
            }
        }
        let target_ior = next.active().map_or(1., |m| m.ior);
        Some((
            next,
            target_ior / current_ior,
            inactive && surface.layers.transmission >= 1.,
        ))
    }
}
