//! Correlate the driver's physical client coordinates with actual GPUI receipts.
//! Event kinds alone cannot distinguish coalesced movement or unrelated input.
use serde_json::Value;

pub(super) fn matches(kind: &str, posted: &Value, received: &Value) -> bool {
    let Some(scale) = received["scale_factor"]
        .as_f64()
        .filter(|scale| *scale > 0.)
    else {
        return false;
    };
    let near = |expected: &str, actual: &str| {
        posted[expected]
            .as_f64()
            .zip(received[actual].as_f64())
            .is_some_and(|(expected, actual)| (expected - actual * scale).abs() <= 0.51)
    };
    if kind == "resize" {
        near("client_width_physical", "width") && near("client_height_physical", "height")
    } else {
        near("client_x_physical", "x")
            && near("client_y_physical", "y")
            && (kind != "move" || posted["dragging"] == received["dragging"])
            && (kind != "wheel" || posted["wheel_direction"] == received["wheel_direction"])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn physical_coordinates_match_logical_receipts_at_fractional_dpi() {
        let posted = json!({"client_x_physical":151,"client_y_physical":300,"dragging":true});
        assert!(matches(
            "move",
            &posted,
            &json!({"x":100.66667,"y":200.,"scale_factor":1.5,"dragging":true})
        ));
        assert!(!matches(
            "move",
            &posted,
            &json!({"x":102.,"y":200.,"scale_factor":1.5,"dragging":true})
        ));
        assert!(!matches(
            "move",
            &posted,
            &json!({"x":100.66667,"y":200.,"scale_factor":1.5,"dragging":false})
        ));
    }

    #[test]
    fn wheel_direction_and_client_size_distinguish_repeated_events() {
        let wheel = json!({"client_x_physical":200,"client_y_physical":150,"wheel_direction":-1});
        assert!(!matches(
            "wheel",
            &wheel,
            &json!({"x":200.,"y":150.,"scale_factor":1.,"wheel_direction":1})
        ));
        assert!(matches(
            "wheel",
            &wheel,
            &json!({"x":200.,"y":150.,"scale_factor":1.,"wheel_direction":-1})
        ));
        let resize = json!({"client_width_physical":1280,"client_height_physical":800});
        assert!(matches(
            "resize",
            &resize,
            &json!({"width":1024.,"height":640.,"scale_factor":1.25})
        ));
        assert!(!matches(
            "resize",
            &resize,
            &json!({"width":1024.,"height":640.,"scale_factor":0.})
        ));
        assert!(!matches(
            "resize",
            &resize,
            &json!({"width":1024.,"height":600.,"scale_factor":1.25})
        ));
    }
}
