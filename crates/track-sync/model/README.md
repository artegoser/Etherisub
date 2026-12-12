# Subaligner speech activity model

`subaligner.bin` contains the trained weights from
[Subaligner 0.3.15](https://pypi.org/project/subaligner/0.3.15/).
See [LICENSE](LICENSE) for Xi Bai’s MIT license. The editor runs inference
locally using Burn’s CPU backend.

To reproduce the file, install NumPy and h5py in a Python environment, then
run these commands from this directory.

```sh
python -m pip download --only-binary=:all: --no-deps subaligner==0.3.15
python export.py subaligner-0.3.15-py3-none-any.whl
```

The converter verifies the wheel digest and reads
`subaligner/models/training/weights/weights.hdf5`. It serializes little-endian
float32 tensors in inference order, folding the hidden batch normalization
layers into the dense layers. It excludes optimizer state.

The Rust test uses a deterministic four-second waveform. Its expected scores
come from librosa 0.9.2 MFCCs and a NumPy evaluation of the original HDF5
layers with Keras 2 hard sigmoid. The model supplies speech probabilities.
Etherisub handles timing correlation, confidence checks and section shifts.
