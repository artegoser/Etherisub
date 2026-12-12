"""Reproduce the embedded Burn weights from the official Subaligner 0.3.15 wheel."""

import hashlib
import io
import sys
import zipfile
from pathlib import Path

import h5py
import numpy as np


def export(weights):
    def layer(name):
        return weights[name][name]

    def norm(index):
        name = "batch_normalization" + (f"_{index}" if index else "")
        data = layer(name)
        scale = data["gamma:0"][:] / np.sqrt(data["moving_variance:0"][:] + 0.001)
        return scale, data["beta:0"][:] - scale * data["moving_mean:0"][:]

    for direction in ("forward_lstm", "backward_lstm"):
        lstm = layer("bidirectional")[direction]
        for key in ("kernel:0", "recurrent_kernel:0", "bias:0"):
            yield lstm[key][:]

    yield from norm(0)
    for i, name in enumerate(("dense", "dense_1", "dense_2", "dense_3")):
        dense = layer(name)
        kernel, bias = dense["kernel:0"][:], dense["bias:0"][:]
        if i < 3:
            scale, offset = norm(i + 1)
            kernel, bias = kernel * scale, bias * scale + offset
        yield kernel
        yield bias


wheel = Path(sys.argv[1]).read_bytes()
if hashlib.sha256(wheel).hexdigest() != "65919165f4888e2f12d864da8a1ff8f185ebe7786db2435056d344e5d41058c1":
    raise ValueError("Expected the Subaligner 0.3.15 wheel from PyPI")
with zipfile.ZipFile(io.BytesIO(wheel)) as archive:
    data = archive.read("subaligner/models/training/weights/weights.hdf5")
with h5py.File(io.BytesIO(data)) as model:
    packed = b"".join(v.astype("<f4").tobytes() for v in export(model["model_weights"]))
Path(__file__).with_name("subaligner.bin").write_bytes(packed)
