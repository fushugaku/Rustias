//! The original generator code, frozen with its staged products, is the oracle
//! for the shortened kernels: every primary waveform, Noise and Formant.
use radias_synth_domain::{
    Phase, Sample,
    noise::{ColoredNoiseParameters, FormantParameters, FormantState, NoiseFilterState},
    pitch::PhaseIncrement,
    primary_oscillator::*,
    unison::{UnisonOscillator, UnisonParameters, UnisonWaveform},
    waveform::WaveformTable,
    waveshaper::ShaperTables,
};

fn saturate(value: i64) -> i32 {
    value.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}
fn high_product(left: i16, right: i16) -> i64 {
    if left == i16::MIN && right == i16::MIN {
        i32::MAX as i64
    } else {
        left as i64 * right as i64 * 2
    }
}
fn multiply_q15(sample: i32, gain: i16) -> i64 {
    let low = (sample as u32 & 65535) as i64 * gain as i64 * 2;
    high_product((sample >> 16) as i16, gain) + (low >> 16)
}

fn folded_quadratic(value: i64, limits: [i32; 2]) -> Sample {
    let current = saturate(value);
    let bound = if current < 0 { limits[1] } else { limits[0] };
    let offset = current as i64 - bound as i64;
    let stored = saturate(offset);
    let magnitude = (saturate((offset | 1).abs()) >> 16) as i16;
    Sample(saturate(multiply_q15(stored, magnitude) + bound as i64))
}

fn colored(state: &mut NoiseFilterState, phase: u32, p: ColoredNoiseParameters) -> Sample {
    let shifted = phase.wrapping_add((p.phase_offset as i32 as u32) << 16) as i32;
    let phase = phase as i32;
    let first_curve = saturate(
        multiply_q15(
            saturate(p.curve_limit as i64 - (phase as i64 | 1).abs()),
            p.curve_scale,
        ) << 8,
    );
    let second_curve = saturate(
        multiply_q15(
            saturate(p.curve_limit as i64 - (shifted as i64 | 1).abs()),
            p.curve_scale,
        ) << 8,
    );
    let difference = multiply_q15(first_curve, (phase as u32 >> 16) as i16)
        - multiply_q15(second_curve, (shifted as u32 >> 16) as i16);
    let excitation =
        saturate(multiply_q15(saturate(difference), p.phase_gain) + ((p.seed_bias as i64) << 16))
            .max(0);
    let gain = (multiply_q15(excitation, (excitation as u32 >> 16) as i16) >> 16) as i16;
    let driven = (difference >> 2) - multiply_q15(state.first, p.feedback) - state.second as i64;
    state.first = saturate(state.first as i64 + multiply_q15(saturate(driven), gain));
    state.second = saturate(state.second as i64 + multiply_q15(state.first, gain));
    folded_quadratic(driven + multiply_q15(state.second, p.feedback), p.limits)
}

fn formant(state: &mut FormantState, p: FormantParameters, excitation_bias: i16) -> Sample {
    let counter = state.counter as i64 * 5 * 65536 + excitation_bias as i64 * 256;
    state.counter = (counter >> 16) as i16;
    let driven = high_product(p.input_gain, state.counter)
        + multiply_q15(state.filter.first, p.feedback)
        - state.filter.second as i64;
    state.filter.first =
        saturate(state.filter.first as i64 + multiply_q15(saturate(driven), p.frequency));
    state.filter.second =
        saturate(state.filter.second as i64 + multiply_q15(state.filter.first, p.frequency));
    let first = multiply_q15(saturate(driven), p.seed_bias);
    let gain = ((p.limits[0] >> 16) as i16).wrapping_sub(p.seed_bias);
    let combined = first + multiply_q15(state.filter.second, gain);
    let stored = saturate(combined);
    let low = (stored as u32 & 65535) as i64 * p.seed_gain as i64 * 2;
    let shaped = ((combined + low) >> 16) + high_product((stored >> 16) as i16, p.seed_gain);
    folded_quadratic(shaped << 3, p.limits)
}

fn curve(table: &WaveformTable, phase: i32, shape: i16) -> i64 {
    let product = ((phase >> 16) as i64 * shape as i64 * 2) as i32;
    let coordinate = saturate((product as i64) << 7);
    table.correction_at(coordinate) + phase as i64
}

fn ramp(
    o: &mut PrimaryOscillator,
    table: &WaveformTable,
    p: PrimaryRampParameters,
    pulse: bool,
) -> Sample {
    o.phase.retreat(p.increment);
    let phase = o.phase.0 as i32;
    let (first, second) = if pulse {
        let width = saturate(high_product(o.offset, 16392) * 2);
        (
            curve(table, phase.wrapping_add(0x7fff0000), p.shape) as i32,
            saturate(curve(table, phase.wrapping_add(width), p.shape)),
        )
    } else {
        let shifted = phase.wrapping_add((o.offset as i32) << 16);
        (
            curve(table, phase, p.shape) as i32,
            saturate(curve(table, shifted, p.shape)),
        )
    };
    let target = high_product(p.offset_target, p.target_gain) as i32;
    let memory = high_product(o.offset, p.memory_gain) as i32;
    o.offset = (saturate(target as i64 + memory as i64) >> 16) as i16;
    let sum = (multiply_q15(second, p.blend) + first as i64) >> 1;
    Sample(saturate(if pulse { -sum } else { sum }))
}

fn triangle(phase: &mut Phase, p: PrimaryTriangleParameters) -> Sample {
    phase.retreat(p.increment);
    let folded = (p.center as i64 * 65536 - ((phase.0 as i32 | 1) as i64).abs()) as i32;
    let mut output =
        saturate(multiply_q15(folded, p.gain) + 2 * multiply_q15(folded, p.edge_gain)) as i64;
    if output - p.upper as i64 * 65536 >= 0 {
        output = p.upper_reflection as i64 * 65536 - output;
    }
    output = saturate(output) as i64;
    if p.lower as i64 * 65536 - output >= 0 {
        output = p.lower_reflection as i64 * 65536 - output;
    }
    Sample(saturate(output * 3))
}

fn sine(o: &mut PrimaryOscillator, p: PrimarySineParameters) -> Sample {
    o.phase.retreat(p.increment);
    o.control_feedback = (saturate(high_product(p.control[0], p.control[1])) >> 16) as i16;
    let folded = (p.center as i64 * 65536 - ((o.phase.0 as i32 | 1) as i64).abs()) as i32;
    let step = saturate(multiply_q15(folded, p.modulation_gain) + p.increment.0 as i32 as i64);
    o.modulated_phase.0 = o.modulated_phase.0.wrapping_add(step as u32);
    let centered =
        saturate(2 * (p.center as i64 * 65536 - ((o.modulated_phase.0 as i32 | 1) as i64).abs()));
    let square = (high_product((centered >> 16) as i16, (centered >> 16) as i16) >> 16) as i16;
    let first = saturate(multiply_q15(p.polynomial[0], square) + p.polynomial[1] as i64);
    let second = (multiply_q15(first, square) + p.polynomial[2] as i64) as i32;
    Sample(saturate(
        -((multiply_q15(second, (centered >> 16) as i16) + centered as i64) | 1),
    ))
}

/// The carrier polynomial shared by Cross and VPM Sine.
fn polynomial_sine(phase: Phase, center: i16, polynomial: [i32; 3]) -> Sample {
    let centered = saturate(2 * (center as i64 * 65536 - ((phase.0 as i32 | 1) as i64).abs()));
    let square = (high_product((centered >> 16) as i16, (centered >> 16) as i16) >> 16) as i16;
    let first = saturate(multiply_q15(polynomial[0], square) + polynomial[1] as i64);
    let second = (multiply_q15(first, square) + polynomial[2] as i64) as i32;
    Sample(saturate(
        multiply_q15(second, (centered >> 16) as i16) + centered as i64,
    ))
}

fn unison(o: &mut UnisonOscillator, p: UnisonParameters, waveform: UnisonWaveform) -> Sample {
    let mut sum = 0i64;
    for (phase, increment) in o.phases.iter_mut().zip(p.increments) {
        phase.retreat(increment);
        let value = phase.0 as i32;
        let shaped = match waveform {
            UnisonWaveform::Saw => {
                let correction = saturate(multiply_q15(value, p.correction_gain) << 8);
                (value as i64 - correction as i64) as i32
            }
            UnisonWaveform::Pulse { bandwidth } => {
                let folded = (0x4000_0000i64 - i64::from(value | 1).abs()) as i32;
                saturate(multiply_q15(folded, bandwidth) << 8)
            }
            UnisonWaveform::Triangle => saturate(0x4000_0000i64 - i64::from(value | 1).abs()),
            UnisonWaveform::Sine { normalization } => {
                let folded = saturate(i64::from(normalization) - i64::from(value | 1).abs());
                saturate(multiply_q15(folded, (value >> 16) as i16))
            }
        };
        sum += multiply_q15(shaped, p.level);
    }
    Sample(saturate(
        if matches!(
            waveform,
            UnisonWaveform::Triangle | UnisonWaveform::Sine { .. }
        ) {
            sum << 1
        } else {
            sum
        },
    ))
}

/// VPM's modulating phase and its phase offset into the carrier.
fn vpm_modulation(o: &mut PrimaryOscillator, m: PrimaryVpmModulatorParameters) {
    o.phase.retreat(m.increment);
    let step =
        saturate(multiply_q15(m.increment.0 as i32, m.ratio) << 6).min((m.limit as i32) << 16);
    o.modulated_phase.retreat(PhaseIncrement(step as u32));
    let folded = m.center as i64 - ((o.modulated_phase.0 as i32 | 1) as i64).abs();
    let modulator = saturate(multiply_q15(o.modulated_phase.0 as i32, (folded >> 16) as i16) << 2);
    o.phase.0 = o
        .phase
        .0
        .wrapping_add(multiply_q15(modulator, m.modulation_gain) as u32);
}

fn cross_modulation(
    o: &mut PrimaryOscillator,
    increment: PhaseIncrement,
    modulator: Sample,
    gain: i16,
) {
    o.phase.retreat(increment);
    o.phase.0 = o
        .phase
        .0
        .wrapping_add(multiply_q15(modulator.0, gain) as u32);
}

fn blended_curves(
    o: &PrimaryOscillator,
    table: &WaveformTable,
    shape: i16,
    offset: i16,
    blend: i16,
) -> Sample {
    let first = curve(table, o.phase.0 as i32, shape) as i32;
    let shifted = o.phase.0.wrapping_add((offset as i32 as u32) << 16);
    let second = saturate(curve(table, shifted as i32, shape));
    Sample(saturate((multiply_q15(second, blend) + first as i64) >> 1))
}

fn original(
    o: &mut PrimaryOscillator,
    table: &WaveformTable,
    p: PrimaryParameters,
    modulator: Sample,
    excitation_bias: i16,
) -> Sample {
    let fixed_carrier = |carrier: PrimaryTriangleParameters| PrimaryTriangleParameters {
        increment: PhaseIncrement(0),
        edge_gain: 0,
        ..carrier
    };
    match p {
        PrimaryParameters::Ramp(p) => ramp(o, table, p, false),
        PrimaryParameters::Pulse(p) => ramp(o, table, p, true),
        PrimaryParameters::Triangle(p) => triangle(&mut o.phase, p),
        PrimaryParameters::Sine(p) => sine(o, p),
        PrimaryParameters::Cross(p) => {
            cross_modulation(o, p.increment, modulator, p.modulation_gain);
            blended_curves(o, table, p.shape, p.offset, p.blend)
        }
        PrimaryParameters::CrossTriangle(p) => {
            cross_modulation(o, p.carrier.increment, modulator, p.modulation_gain);
            triangle(&mut o.phase, fixed_carrier(p.carrier))
        }
        PrimaryParameters::CrossSine(p) => {
            cross_modulation(o, p.increment, modulator, p.modulation_gain);
            polynomial_sine(o.phase, p.center, p.polynomial)
        }
        PrimaryParameters::Unison(p) => {
            let sample = unison(&mut o.unison, p, UnisonWaveform::Saw);
            o.phase = o.unison.phases[0];
            sample
        }
        PrimaryParameters::UnisonCarrier(p) => {
            let sample = unison(&mut o.unison, p.parameters, p.waveform);
            o.phase = o.unison.phases[0];
            sample
        }
        PrimaryParameters::Vpm(p) => {
            vpm_modulation(
                o,
                PrimaryVpmModulatorParameters {
                    increment: p.increment,
                    modulation_gain: p.modulation_gain,
                    ratio: p.ratio,
                    limit: p.limit,
                    center: p.center,
                },
            );
            blended_curves(o, table, p.shape, p.offset, p.blend)
        }
        PrimaryParameters::VpmCarrier(p) => {
            vpm_modulation(o, p.modulator);
            match p.carrier {
                PrimaryVpmCarrier::Triangle(carrier) => {
                    triangle(&mut o.phase, fixed_carrier(carrier))
                }
                PrimaryVpmCarrier::Sine { center, polynomial } => {
                    polynomial_sine(o.phase, center, polynomial)
                }
            }
        }
        PrimaryParameters::Noise(p) => {
            o.phase.retreat(p.increment);
            colored(&mut o.noise, o.phase.0, p.generator)
        }
        PrimaryParameters::Formant(p) => {
            o.phase.retreat(p.increment);
            formant(&mut o.formant, p.generator, excitation_bias)
        }
    }
}

struct Random(u64);
impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// Uniform, or one time in four an edge that saturates or meets MIN16 halves.
    fn word(&mut self) -> i32 {
        let r = self.next();
        if r & 3 != 0 {
            return (r >> 16) as i32;
        }
        let edges = [
            i32::MIN,
            i32::MIN + 1,
            i32::MIN + 0xffff,
            i32::MIN + 0x10000,
            -1,
            0,
            1,
            i32::MAX - 1,
            i32::MAX,
            0x7fff_7fff,
            0x4000_0000,
            -0x4000_0000,
        ];
        let low = if r & 4 != 0 {
            (r >> 32) as i32 & 0xffff
        } else {
            0
        };
        edges[(r >> 8) as usize % edges.len()] ^ low
    }
    fn half(&mut self) -> i16 {
        let r = self.next();
        if r & 3 != 0 {
            return (r >> 24) as i16;
        }
        let edges = [
            i16::MIN,
            i16::MIN + 1,
            -1,
            0,
            1,
            i16::MAX - 1,
            i16::MAX,
            0x4000,
            -0x4000,
        ];
        edges[(r >> 8) as usize % edges.len()]
    }
    fn increment(&mut self) -> PhaseIncrement {
        PhaseIncrement(self.word() as u32)
    }
    fn below(&mut self, n: u64) -> u64 {
        (self.next() >> 11) % n
    }
}

fn triangle_parameters(r: &mut Random) -> PrimaryTriangleParameters {
    PrimaryTriangleParameters {
        increment: r.increment(),
        center: r.half(),
        gain: r.half(),
        edge_gain: r.half(),
        upper: r.half(),
        upper_reflection: r.half(),
        lower: r.half(),
        lower_reflection: r.half(),
    }
}
fn unison_parameters(r: &mut Random) -> UnisonParameters {
    UnisonParameters {
        increments: core::array::from_fn(|_| r.increment()),
        detune: r.half() as u16,
        correction_gain: r.half(),
        level: r.half(),
    }
}
fn ramp_parameters(r: &mut Random) -> PrimaryRampParameters {
    PrimaryRampParameters {
        increment: r.increment(),
        shape: r.half(),
        blend: r.half(),
        offset_target: r.half(),
        target_gain: r.half(),
        memory_gain: r.half(),
    }
}
fn vpm_modulator(r: &mut Random) -> PrimaryVpmModulatorParameters {
    PrimaryVpmModulatorParameters {
        increment: r.increment(),
        modulation_gain: r.half(),
        ratio: r.half(),
        limit: r.half(),
        center: r.word(),
    }
}

fn parameters(r: &mut Random) -> PrimaryParameters {
    match r.below(13) {
        0 => PrimaryParameters::Ramp(ramp_parameters(r)),
        1 => PrimaryParameters::Pulse(ramp_parameters(r)),
        2 => PrimaryParameters::Triangle(triangle_parameters(r)),
        3 => PrimaryParameters::Sine(PrimarySineParameters {
            increment: r.increment(),
            modulation_gain: r.half(),
            control: [r.half(), r.half()],
            center: r.half(),
            polynomial: [r.word(), r.word(), r.word()],
        }),
        4 => PrimaryParameters::Noise(PrimaryNoiseParameters {
            increment: r.increment(),
            generator: ColoredNoiseParameters {
                phase_gain: r.half(),
                seed_bias: r.half(),
                curve_scale: r.half(),
                phase_offset: r.half(),
                curve_limit: r.word(),
                feedback: r.half(),
                limits: [r.word(), r.word()],
            },
        }),
        5 => PrimaryParameters::Formant(PrimaryFormantParameters {
            increment: r.increment(),
            generator: FormantParameters {
                seed_gain: r.half(),
                seed_bias: r.half(),
                frequency: r.half(),
                input_gain: r.half(),
                feedback: r.half(),
                limits: [r.word(), r.word()],
            },
        }),
        6 => PrimaryParameters::Cross(PrimaryCrossParameters {
            increment: r.increment(),
            modulation_gain: r.half(),
            shape: r.half(),
            offset: r.half(),
            blend: r.half(),
        }),
        7 => PrimaryParameters::CrossTriangle(PrimaryCrossTriangleParameters {
            carrier: triangle_parameters(r),
            modulation_gain: r.half(),
        }),
        8 => PrimaryParameters::CrossSine(PrimaryCrossSineParameters {
            increment: r.increment(),
            modulation_gain: r.half(),
            center: r.half(),
            polynomial: [r.word(), r.word(), r.word()],
        }),
        9 => PrimaryParameters::Unison(unison_parameters(r)),
        10 => PrimaryParameters::UnisonCarrier(PrimaryUnisonCarrierParameters {
            parameters: unison_parameters(r),
            waveform: match r.below(4) {
                0 => UnisonWaveform::Saw,
                1 => UnisonWaveform::Pulse {
                    bandwidth: r.half(),
                },
                2 => UnisonWaveform::Triangle,
                _ => UnisonWaveform::Sine {
                    normalization: r.word(),
                },
            },
        }),
        11 => {
            let m = vpm_modulator(r);
            PrimaryParameters::Vpm(PrimaryVpmParameters {
                increment: m.increment,
                modulation_gain: m.modulation_gain,
                ratio: m.ratio,
                limit: m.limit,
                center: m.center,
                shape: r.half(),
                offset: r.half(),
                blend: r.half(),
            })
        }
        _ => PrimaryParameters::VpmCarrier(PrimaryVpmCarrierParameters {
            modulator: vpm_modulator(r),
            carrier: if r.below(2) == 0 {
                PrimaryVpmCarrier::Triangle(triangle_parameters(r))
            } else {
                PrimaryVpmCarrier::Sine {
                    center: r.half(),
                    polynomial: [r.word(), r.word(), r.word()],
                }
            },
        }),
    }
}

fn oscillator(r: &mut Random) -> PrimaryOscillator {
    let mut phase = || Phase(r.word() as u32);
    let unison = UnisonOscillator {
        phases: core::array::from_fn(|_| phase()),
    };
    PrimaryOscillator {
        phase: Phase(r.word() as u32),
        offset: r.half(),
        modulated_phase: Phase(r.word() as u32),
        control_feedback: r.half(),
        unison,
        noise: NoiseFilterState {
            first: r.word(),
            second: r.word(),
        },
        formant: FormantState {
            counter: r.half(),
            filter: NoiseFilterState {
                first: r.word(),
                second: r.word(),
            },
        },
    }
}

fn table(r: &mut Random) -> WaveformTable {
    WaveformTable {
        correction: core::array::from_fn(|_| r.half()),
        shapers: ShaperTables {
            sub_edges: core::array::from_fn(|_| r.half()),
        },
    }
}

fn compare(
    table: &WaveformTable,
    p: PrimaryParameters,
    mut fast: PrimaryOscillator,
    r: &mut Random,
    steps: usize,
) {
    let mut frozen = fast;
    for step in 0..steps {
        let (modulator, bias) = (Sample(r.word()), r.half());
        let expected = original(&mut frozen, table, p, modulator, bias);
        let actual = fast.next_with_modulator_and_bias(table, p, modulator, bias);
        assert_eq!(actual, expected, "step {step}: {p:?}");
        assert_eq!(fast, frozen, "step {step}: {p:?}");
    }
}

#[test]
fn every_primary_waveform_keeps_its_staged_rounding_and_saturation() {
    let mut r = Random(0x5eed_c01d_f00d_cafe);
    for _ in 0..40_000 {
        let table = table(&mut r);
        let p = parameters(&mut r);
        let start = oscillator(&mut r);
        compare(&table, p, start, &mut r, 32);
    }
}

#[test]
fn firmware_initialized_waveforms_keep_every_sample() {
    let mut r = Random(0x0123_4567_89ab_cdef);
    let table = WaveformTable {
        correction: core::array::from_fn(|i| ((i as i32 - 64) * 211) as i16),
        shapers: ShaperTables {
            sub_edges: core::array::from_fn(|i| 16384usize.checked_div(i).unwrap_or(32767) as i16),
        },
    };
    for increment in [0x0001_0000, 0x0123_4567, 0x0800_0000, 0x3fff_ffff] {
        let increment = PhaseIncrement(increment);
        let parameters = (0..4)
            .filter_map(|s| PrimaryParameters::waveform(s, increment, 0x2000))
            .chain((0..4).filter_map(|s| PrimaryParameters::cross_waveform(s, increment, 0x2000)))
            .chain((0..4).filter_map(|s| PrimaryParameters::unison_waveform(s, increment)))
            .chain((0..4).filter_map(|s| PrimaryParameters::vpm_waveform(s, increment, 0x2000)))
            .chain((4..6).filter_map(|s| PrimaryParameters::noise_waveform(s, increment)));
        for p in parameters {
            compare(&table, p, PrimaryOscillator::default(), &mut r, 4096);
        }
    }
}

#[test]
fn ramp_and_pulse_reach_both_ends_of_the_halved_blend() {
    // A full-scale table puts curves at 0x7fff0000 + phase: phase 0x80020000
    // with Pulse's first offset reaches MIN, a saturated width carries the
    // second curve to MAX, and a MIN16 blend halves their sum to exactly MIN.
    let mut r = Random(0x0bad_5eed_0000_0001);
    for fill in [i16::MAX, i16::MIN, 0] {
        let table = WaveformTable {
            correction: [fill; 129],
            shapers: ShaperTables {
                sub_edges: [0; 129],
            },
        };
        for offset in [i16::MIN, -1, 0, 1, i16::MAX] {
            for blend in [i16::MIN, -1, 0, i16::MAX] {
                for base in [0x8002_0000u32, 0x8000_0000, 0x0001_0000, 0x7fff_ffff, 0] {
                    for delta in [0u32, 1, 0xffff, 0x1_0000, 0xffff_ffff] {
                        let p = PrimaryRampParameters {
                            increment: PhaseIncrement(0),
                            shape: 0,
                            blend,
                            offset_target: r.half(),
                            target_gain: r.half(),
                            memory_gain: r.half(),
                        };
                        let start = PrimaryOscillator {
                            phase: Phase(base.wrapping_add(delta)),
                            offset,
                            ..PrimaryOscillator::default()
                        };
                        compare(&table, PrimaryParameters::Ramp(p), start, &mut r, 2);
                        compare(&table, PrimaryParameters::Pulse(p), start, &mut r, 2);
                    }
                }
            }
        }
    }
}
