use crate::{FRAME, Frame};
use deep_filter_rt::tract::{DfParams, DfTract, RuntimeParams};
use ndarray::{ArrayView2, ArrayViewMut2};

/// The model itself. Allocates memory, so it must not run on a thread that serves a device.
pub struct Denoiser {
    model: DfTract,
}

impl Denoiser {
    /// Samples by which the output lags behind the input.
    pub const DELAY: usize = FRAME;

    /// Takes up to a second.
    pub fn load() -> Self {
        // The model is part of the program, so loading works always or never.
        let parameters = DfParams::from_bytes(
            include_bytes!("../model/config.ini"),
            include_bytes!("../model/enc.onnx").to_vec(),
            include_bytes!("../model/erb_dec.onnx").to_vec(),
            include_bytes!("../model/df_dec.onnx").to_vec(),
        )
        .expect("the embedded model has a valid description");
        let model = DfTract::new(parameters, &RuntimeParams::default())
            .expect("the embedded model can be loaded");
        assert_eq!((model.hop_size, model.delay()), (FRAME, Self::DELAY));
        let mut denoiser = Self { model };
        // The first run prepares buffers and takes much longer than the following ones.
        denoiser.process(&[1e-3; FRAME], &mut [0.0; FRAME]);
        denoiser
    }

    pub fn process(&mut self, noisy: &Frame, clean: &mut Frame) {
        let input = ArrayView2::from(std::slice::from_ref(noisy));
        let output = ArrayViewMut2::from(std::slice::from_mut(clean));
        if self.model.process(input, output).is_err() {
            // Only possible for wrong frame sizes, which the types rule out.
            clean.fill(0.0);
        }
    }
}
