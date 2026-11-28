//! Native six-axis viewport navigation. Devices are optional on both platforms.
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::SpaceMouse;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub(crate) use windows::SpaceMouse;

pub(crate) fn navigate(
    camera: &mut crate::viewport::Camera,
    axes: [f32; 6],
    roll_enabled: bool,
) -> bool {
    use crate::{
        document::{add, mul, sub},
        viewport::CameraBasis,
    };
    let [tx, ty, tz, rx, ry, rz] = axes;
    let roll = if roll_enabled { ry } else { 0. };
    if [tx, ty, tz, rx, roll, rz] == [0.; 6] {
        return false;
    }
    // Fermium-Ooze's SpaceNavigatorProHID maps raw translation to local
    // (right, up, forward) = (X, -Z, -Y), and rotation to (-Rx, Rz, Ry).
    // Beaver3D's local Z points backward and its yaw has the opposite sign.
    let basis = CameraBasis::new(camera);
    let translation = basis.unrotate(mul([tx, -tz, ty], 4.7 * 0.00004));
    camera.target = add(camera.target, translation);
    // Reposition the orbit center so looking around never moves the eye.
    // Forward flight translates freely through the subject and does not use
    // the positive orbit distance as a boundary or a movement speed control.
    if rx != 0. || rz != 0. || roll != 0. {
        let eye = camera.eye();
        camera.pitch = (camera.pitch - rx * 0.00001).clamp(-89f32.to_radians(), 89f32.to_radians());
        camera.yaw -= rz * 0.00001;
        camera.roll += roll * 0.00001;
        camera.target = sub(
            eye,
            CameraBasis::new(camera).unrotate([-camera.pan[0], -camera.pan[1], camera.distance]),
        );
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::viewport::Camera;

    fn straight() -> Camera {
        Camera {
            yaw: 0.,
            pitch: 0.,
            ..Camera::default()
        }
    }

    fn close(actual: [f32; 3], expected: [f32; 3]) {
        for (a, b) in actual.into_iter().zip(expected) {
            assert!((a - b).abs() < 1e-4, "{actual:?} != {expected:?}");
        }
    }

    #[test]
    fn fermium_ooze_hid_translation_directions() {
        // Raw +X moves right, raw -Z moves up, raw -Y moves forward.
        for (axis, expected) in [(0, [1., 0., 0.]), (1, [0., 0., 1.]), (2, [0., -1., 0.])] {
            for sign in [-1., 1.] {
                let mut camera = straight();
                let before = camera.eye();
                let mut axes = [0.; 6];
                axes[axis] = sign * 100.;
                assert!(navigate(&mut camera, axes, false));
                close(
                    std::array::from_fn(|i| (camera.eye()[i] - before[i]) / 0.0188),
                    expected.map(|v| v * sign),
                );
            }
        }
    }

    #[test]
    fn translation_follows_camera_heading_and_bank() {
        let mut camera = Camera {
            yaw: std::f32::consts::FRAC_PI_2,
            ..straight()
        };
        let before = camera.eye();
        navigate(&mut camera, [0., -100., 0., 0., 0., 0.], false);
        close(camera.eye(), [before[0] - 0.0188, before[1], before[2]]);
        let mut camera = Camera {
            roll: std::f32::consts::FRAC_PI_2,
            ..straight()
        };
        let before = camera.eye();
        navigate(&mut camera, [100., 0., 0., 0., 0., 0.], true);
        close(camera.eye(), [before[0], before[1] + 0.0188, before[2]]);
    }

    #[test]
    fn fermium_ooze_rotation_directions_and_middle_mouse_roll() {
        let mut camera = straight();
        navigate(&mut camera, [0., 0., 0., 100., 0., 100.], false);
        assert!(camera.pitch < 0.); // Raw +Rx looks up.
        assert!(camera.yaw < 0.); // Raw +Rz looks right.
        assert!(!navigate(&mut camera, [0., 0., 0., 0., 100., 0.], false));
        assert_eq!(camera.roll, 0.);
        navigate(&mut camera, [0., 0., 0., 0., 100., 0.], true);
        assert!(camera.roll > 0.);
    }

    #[test]
    fn looking_around_keeps_the_eye_fixed_after_flying() {
        let mut camera = Camera {
            pan: [0.3, -0.2],
            target: [3., -1., 2.],
            ..Camera::default()
        };
        navigate(&mut camera, [100., -200., 300., 0., 0., 0.], true);
        let before = camera.eye();
        for _ in 0..100 {
            navigate(&mut camera, [0., 0., 0., 100., -150., 200.], true);
            close(camera.eye(), before);
        }
    }

    #[test]
    fn forward_flight_passes_through_scene_origin_without_distance_limits() {
        let mut camera = straight();
        for _ in 0..400 {
            navigate(&mut camera, [0., -1000., 0., 0., 0., 0.], false);
        }
        assert!(camera.eye()[2] < -50.);
        assert_eq!(camera.distance, 4.7);
        for _ in 0..400 {
            navigate(&mut camera, [0., 1000., 0., 0., 0., 0.], false);
        }
        close(camera.eye(), straight().eye());
    }

    #[test]
    fn idle_input_pitch_limits_and_project_compatibility() {
        let mut camera = straight();
        assert!(!navigate(&mut camera, [0.; 6], false));
        navigate(&mut camera, [0., 0., 0., 1e6, 0., 0.], false);
        assert_eq!(camera.pitch, -89f32.to_radians());
        navigate(&mut camera, [0., 0., 0., -1e6, 0., 0.], false);
        assert_eq!(camera.pitch, 89f32.to_radians());
        let serialized = serde_json::to_value(&camera).unwrap();
        let restored: Camera = serde_json::from_value(serialized.clone()).unwrap();
        close(restored.eye(), camera.eye());
        let mut old = serialized;
        old.as_object_mut().unwrap().remove("target");
        let old: Camera = serde_json::from_value(old).unwrap();
        assert_eq!(old.target, [0.; 3]);
    }
}
