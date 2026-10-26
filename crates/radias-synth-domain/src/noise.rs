//! Original phase-driven Noise and recursive Formant generators, Master C0A8/C1A8.
use crate::{
    Sample,
    fixed::{
        below_limit, high_product, multiply_q15, multiply_q15_regular, saturate,
        saturate_shifted_q15,
    },
};

/// Per-voice frame22 state; Master A19A..A1B1 also commits the current
/// output to frame28. Its low fraction is stored but not fed back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MixerNoise {
    pub state: i32,
}

/// The original Master initializes three separate banks of twelve physical
/// frame states from two accepted boot input words, E0D4..E13E.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoiseFrameSeeds {
    pub primary: [crate::Phase; 12],
    pub secondary: [crate::Phase; 12],
    pub mixer: [MixerNoise; 12],
}

impl NoiseFrameSeeds {
    pub fn from_inputs(first: i16, second: i16) -> Self {
        let mut state = (first as u16).wrapping_add(second as u16);
        let mut next = || {
            state = state.wrapping_mul(5).wrapping_add(1);
            crate::Phase(u32::from(state) << 16)
        };
        let primary = core::array::from_fn(|_| next());
        state = state.wrapping_add(1);
        let mut next = || {
            state = state.wrapping_mul(5).wrapping_add(1);
            crate::Phase(u32::from(state) << 16)
        };
        let secondary = core::array::from_fn(|_| next());
        state = state.wrapping_add(1);
        let mixer = core::array::from_fn(|_| {
            state = state.wrapping_mul(5).wrapping_add(1);
            MixerNoise {
                state: (u32::from(state) << 16) as i32,
            }
        });
        Self {
            primary,
            secondary,
            mixer,
        }
    }
}
impl MixerNoise {
    pub fn next_word(&mut self, excitation_bias: i16) -> i16 {
        let next = (self.state >> 16) as i64 * 5 * 65536 + excitation_bias as i64 * 256;
        self.state = next as i32;
        (self.state >> 16) as i16
    }
}

/// Original unsigned low sample half followed by signed high/gain product.
#[inline]
fn signed_gain(sample: i32, gain: i16) -> i64 {
    multiply_q15(sample, gain)
}

#[inline]
fn folded_quadratic(value: i64, limits: [i32; 2]) -> Sample {
    let current = saturate(value);
    let bound = if current < 0 { limits[1] } else { limits[0] };
    let offset = current as i64 - bound as i64;
    let stored = saturate(offset);
    // |offset|1| is positive, so only the upper bound saturates, and the high
    // half is a nonnegative gain whose product cannot saturate.
    let magnitude = ((offset | 1).abs().min(i32::MAX as i64) >> 16) as i16;
    Sample(saturate(
        multiply_q15_regular(stored, magnitude) + bound as i64,
    ))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NoiseFilterState {
    pub first: i32,
    pub second: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColoredNoiseParameters {
    pub phase_gain: i16,
    pub seed_bias: i16,
    pub curve_scale: i16,
    pub phase_offset: i16,
    pub curve_limit: i32,
    pub feedback: i16,
    pub limits: [i32; 2],
}
impl NoiseFilterState {
    pub fn colored(&mut self, phase: u32, p: ColoredNoiseParameters) -> Sample {
        // Only a MIN16 phase gain or feedback can saturate a high product that
        // matters (the shifted curve products saturate either way); every other
        // parameter set takes the same products without that correction.
        if p.phase_gain == i16::MIN || p.feedback == i16::MIN {
            self.colored_with::<true>(phase, p)
        } else {
            self.colored_with::<false>(phase, p)
        }
    }

    #[inline(always)]
    fn colored_with<const MINIMUM_GAIN: bool>(
        &mut self,
        phase: u32,
        p: ColoredNoiseParameters,
    ) -> Sample {
        let parameter_gain = |sample, gain| {
            if MINIMUM_GAIN {
                signed_gain(sample, gain)
            } else {
                multiply_q15_regular(sample, gain)
            }
        };
        let shifted = phase.wrapping_add((p.phase_offset as i32 as u32) << 16) as i32;
        let phase = phase as i32;
        let first_curve = saturate_shifted_q15(below_limit(p.curve_limit, phase), p.curve_scale, 8);
        let second_curve =
            saturate_shifted_q15(below_limit(p.curve_limit, shifted), p.curve_scale, 8);
        let difference = signed_gain(first_curve, (phase as u32 >> 16) as i16)
            - signed_gain(second_curve, (shifted as u32 >> 16) as i16);
        // saturate(..).max(0) is one clamp to the nonnegative half.
        let excitation = (parameter_gain(saturate(difference), p.phase_gain)
            + ((p.seed_bias as i64) << 16))
            .clamp(0, i32::MAX as i64) as i32;
        // A nonnegative sample and high half: floor(e*(e>>16)/2^31) is a gain
        // in 0..=32767, and neither product below can saturate a high half.
        let gain = (multiply_q15_regular(excitation, (excitation >> 16) as i16) >> 16) as i16;
        let driven =
            (difference >> 2) - parameter_gain(self.first, p.feedback) - self.second as i64;
        self.first = saturate(self.first as i64 + multiply_q15_regular(saturate(driven), gain));
        self.second = saturate(self.second as i64 + multiply_q15_regular(self.first, gain));
        folded_quadratic(driven + parameter_gain(self.second, p.feedback), p.limits)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FormantState {
    pub counter: i16,
    pub filter: NoiseFilterState,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormantParameters {
    pub seed_gain: i16,
    pub seed_bias: i16,
    pub frequency: i16,
    pub input_gain: i16,
    pub feedback: i16,
    pub limits: [i32; 2],
}
impl FormantState {
    pub fn sample(&mut self, p: FormantParameters, excitation_bias: i16) -> Sample {
        let gain = ((p.limits[0] >> 16) as i16).wrapping_sub(p.seed_bias);
        // Only a MIN16 gain can saturate a high product; every other parameter
        // set takes the same products without that correction.
        if [p.feedback, p.frequency, p.seed_bias, gain].contains(&i16::MIN) {
            self.sample_with::<true>(p, gain, excitation_bias)
        } else {
            self.sample_with::<false>(p, gain, excitation_bias)
        }
    }

    #[inline(always)]
    fn sample_with<const MINIMUM_GAIN: bool>(
        &mut self,
        p: FormantParameters,
        gain: i16,
        excitation_bias: i16,
    ) -> Sample {
        let product = |sample, gain| {
            if MINIMUM_GAIN {
                signed_gain(sample, gain)
            } else {
                multiply_q15_regular(sample, gain)
            }
        };
        let counter = self.counter as i64 * 5 * 65536 + excitation_bias as i64 * 256;
        self.counter = (counter >> 16) as i16;
        let driven = high_product(p.input_gain, self.counter)
            + product(self.filter.first, p.feedback)
            - self.filter.second as i64;
        self.filter.first =
            saturate(self.filter.first as i64 + product(saturate(driven), p.frequency));
        self.filter.second =
            saturate(self.filter.second as i64 + product(self.filter.first, p.frequency));
        let first = product(saturate(driven), p.seed_bias);
        let combined = first + product(self.filter.second, gain);
        let stored = saturate(combined);
        // The original low product is signed in its coefficient; the high
        // product is also signed, and the old wide result joins before shifting.
        // The high half adds whole multiples of 2^16 there, so one product
        // carries both. A saturated MIN16*MIN16 high product would be one unit
        // lower, but then shaped is at least 2^31 - 2^17 and the shift below
        // saturates to MAX either way.
        let shaped = (combined + 2 * i64::from(stored) * i64::from(p.seed_gain)) >> 16;
        folded_quadratic(shaped << 3, p.limits)
    }
}
