//! Materials: stiffness (Young's modulus, Poisson's ratio), strength (yield), density and the thermal properties
//! (conductivity, specific heat, expansion), in SI units.
//!
//! The presets are typical handbook values for the common grades, not a supplier's certified numbers: a part that matters is
//! checked against the material's own data sheet. The thermal values are typical room-temperature data-sheet figures for these
//! grades, not taken from one checked source; sources differ by a few percent, and the values drift with temperature.

#[derive(Clone, Debug, PartialEq)]
pub struct Material {
    pub name: String,
    /// Young's modulus, Pa.
    pub youngs_modulus: f64,
    pub poissons_ratio: f64,
    /// Yield strength, Pa: the stress at which the part bends for good.
    pub yield_strength: f64,
    /// kg/m³ (for the part's own weight, and the heat it holds).
    pub density: f64,
    /// Thermal conductivity, W/(m·K); 0 when not known.
    pub conductivity: f64,
    /// Specific heat, J/(kg·K); 0 when not known.
    pub specific_heat: f64,
    /// Linear thermal expansion, 1/K; 0 when not known.
    pub expansion: f64,
}

impl Material {
    /// A material without its thermal properties (`with_heat` adds them).
    pub fn new(name: &str, e_gpa: f64, nu: f64, yield_mpa: f64, density: f64) -> Material {
        Material {
            name: name.to_string(),
            youngs_modulus: e_gpa * 1e9,
            poissons_ratio: nu,
            yield_strength: yield_mpa * 1e6,
            density,
            conductivity: 0.0,
            specific_heat: 0.0,
            expansion: 0.0,
        }
    }

    /// The material with its thermal properties: conductivity in W/(m·K), specific heat in J/(kg·K), expansion in µm/(m·K)
    /// as data sheets give it.
    pub fn with_heat(self, conductivity: f64, specific_heat: f64, expansion_um: f64) -> Material {
        Material { conductivity, specific_heat, expansion: expansion_um * 1e-6, ..self }
    }

    /// Typical values for the grades most often cut and bent.
    pub fn presets() -> Vec<Material> {
        vec![
            Material::new("Mild steel (A36)", 200.0, 0.26, 250.0, 7850.0).with_heat(51.9, 486.0, 11.7),
            Material::new("Cold-rolled steel (1008)", 200.0, 0.29, 285.0, 7870.0).with_heat(63.9, 434.0, 12.2),
            Material::new("Stainless steel (304)", 193.0, 0.29, 215.0, 8000.0).with_heat(16.2, 500.0, 17.3),
            Material::new("Aluminium (6061-T6)", 68.9, 0.33, 276.0, 2700.0).with_heat(167.0, 896.0, 23.6),
            Material::new("Aluminium (5052-H32)", 70.3, 0.33, 193.0, 2680.0).with_heat(138.0, 880.0, 23.8),
            Material::new("Titanium (Grade 5)", 113.8, 0.34, 880.0, 4430.0).with_heat(6.7, 526.0, 8.6),
        ]
    }

    /// The 6x6 elasticity matrix (Voigt order xx, yy, zz, xy, yz, zx; engineering shear strains).
    pub fn elasticity(&self) -> [[f64; 6]; 6] {
        let (e, nu) = (self.youngs_modulus, self.poissons_ratio);
        let lambda = e * nu / ((1.0 + nu) * (1.0 - 2.0 * nu));
        let mu = e / (2.0 * (1.0 + nu));
        let mut d = [[0.0; 6]; 6];
        for i in 0..3 {
            d[i][..3].fill(lambda);
            d[i][i] = lambda + 2.0 * mu;
            d[i + 3][i + 3] = mu;
        }
        d
    }

    /// Whether the numbers can be solved with (positive stiffness, Poisson's ratio below 0.5).
    pub fn check(&self) -> Result<(), String> {
        if self.youngs_modulus.is_nan() || self.youngs_modulus <= 0.0 {
            return Err("the material's Young's modulus has to be more than 0".into());
        }
        if !(self.poissons_ratio > -0.99 && self.poissons_ratio < 0.49) {
            return Err("the material's Poisson's ratio has to be between -0.99 and 0.49".into());
        }
        if self.yield_strength.is_nan() || self.yield_strength <= 0.0 {
            return Err("the material's yield strength has to be more than 0".into());
        }
        Ok(())
    }

    /// Whether heat can be worked out with it: a conductivity, and for heat over time a density and specific heat.
    pub fn check_heat(&self, over_time: bool) -> Result<(), String> {
        if !(self.conductivity > 0.0 && self.conductivity.is_finite()) {
            return Err("the material's thermal conductivity has to be above zero".into());
        }
        if over_time && !(self.density > 0.0 && self.density.is_finite() && self.specific_heat > 0.0 && self.specific_heat.is_finite()) {
            return Err("heat over time needs the material's density and specific heat above zero".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_preset_has_its_thermal_properties() {
        for m in Material::presets() {
            assert!(m.check().is_ok() && m.check_heat(true).is_ok(), "{}", m.name);
            // metals: conductivity from a few W/(m·K) (titanium) to about 200 (aluminium), specific heat a few hundred
            // J/(kg·K), expansion 8 to 24 µm/(m·K)
            assert!(m.conductivity > 5.0 && m.conductivity < 250.0, "{}", m.name);
            assert!(m.specific_heat > 400.0 && m.specific_heat < 1000.0, "{}", m.name);
            assert!(m.expansion > 8e-6 && m.expansion < 25e-6, "{}", m.name);
        }
        let bare = Material::new("unknown", 200.0, 0.3, 250.0, 7850.0);
        assert!(bare.check().is_ok() && bare.check_heat(false).unwrap_err().contains("conductivity"));
        assert!(bare.with_heat(50.0, 0.0, 12.0).check_heat(true).unwrap_err().contains("specific heat"));
    }
}
