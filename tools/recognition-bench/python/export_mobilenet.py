"""Export MobileNetV4-small (ImageNet-1k, 224x224) to a float32 ONNX file."""

import argparse

import timm
import torch
from safetensors.torch import load_file


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--weights", required=True, help="model.safetensors")
    parser.add_argument("--out", required=True, help="output ONNX file")
    args = parser.parse_args()

    torch.set_num_threads(1)
    model = timm.create_model("mobilenetv4_conv_small", pretrained=False, num_classes=1000)
    model.load_state_dict(load_file(args.weights), strict=True)
    model.eval()
    torch.onnx.export(
        model,
        (torch.zeros(1, 3, 224, 224),),
        args.out,
        opset_version=17,
        input_names=["image"],
        output_names=["logits"],
        # The TorchScript exporter needs no onnxscript and keeps the graph small.
        dynamo=False,
    )


if __name__ == "__main__":
    main()
