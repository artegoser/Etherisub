//! CPU inference for Subaligner's two-frame bidirectional LSTM.
//! See model/export.py for the tensor order and folded batch normalizations.

use burn_ndarray::NdArray;
use burn_tensor::{Tensor, TensorData, activation};

type Matrix = Tensor<NdArray<f32>, 2>;

fn matrix(values: Vec<f32>, rows: usize, columns: usize) -> Matrix {
    Matrix::from_data(
        TensorData::new(values, [rows, columns]),
        &Default::default(),
    )
}

struct Lstm {
    input: Matrix,
    recurrent: Matrix,
    bias: Matrix,
}

impl Lstm {
    fn run(&self, first: Matrix, last: Matrix) -> Matrix {
        // Keras 2 hard_sigmoid has a different slope from newer implementations.
        let gate = |x: Matrix| (x * 0.2 + 0.5).clamp(0., 1.);
        let step = |x: Matrix, state: Option<(Matrix, Matrix)>| {
            let mut z = x.matmul(self.input.clone()) + self.bias.clone();
            let cell = if let Some((hidden, cell)) = state {
                z = z + hidden.matmul(self.recurrent.clone());
                Some(cell)
            } else {
                None
            };
            let [input, forget, candidate, output] = z.chunk(4, 1).try_into().unwrap();
            let mut next = gate(input) * candidate.tanh();
            if let Some(cell) = cell {
                next = next + gate(forget) * cell;
            }
            (gate(output) * next.clone().tanh(), next)
        };
        step(last, Some(step(first, None))).0
    }
}

pub(super) struct Network {
    forward: Lstm,
    backward: Lstm,
    scale: Matrix,
    shift: Matrix,
    dense: [(Matrix, Matrix); 4],
}

impl Network {
    pub fn load() -> Self {
        let weights = include_bytes!("../model/subaligner.bin");
        let (words, tail) = weights.as_chunks::<4>();
        debug_assert!(tail.is_empty());
        let mut values = words.iter().copied().map(f32::from_le_bytes);
        let mut read = |r, c| matrix(values.by_ref().take(r * c).collect(), r, c);
        let mut lstm = || Lstm {
            input: read(13, 256),
            recurrent: read(64, 256),
            bias: read(1, 256),
        };
        let model = Self {
            forward: lstm(),
            backward: lstm(),
            scale: read(1, 128),
            shift: read(1, 128),
            dense: [(128, 48), (48, 32), (32, 16), (16, 1)].map(|(r, c)| (read(r, c), read(1, c))),
        };
        debug_assert!(values.next().is_none());
        model
    }

    pub fn predict(&self, windows: &[[[f32; 13]; 2]]) -> Vec<f32> {
        let input = |t: usize| {
            matrix(
                windows.iter().flat_map(|w| w[t]).collect(),
                windows.len(),
                13,
            )
        };
        let (newer, older) = (input(0), input(1));
        let hidden = Matrix::cat(
            vec![
                self.forward.run(newer.clone(), older.clone()),
                self.backward.run(older, newer),
            ],
            1,
        );
        let mut x = hidden * self.scale.clone() + self.shift.clone();
        for (kernel, bias) in &self.dense {
            x = activation::relu(x).matmul(kernel.clone()) + bias.clone();
        }
        activation::sigmoid(x).into_data().to_vec::<f32>().unwrap()
    }
}
