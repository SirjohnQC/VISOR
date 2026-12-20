# Models

## yolox_nano.onnx

- What: YOLOX-Nano, an 80-class COCO object detector. VISOR uses class 0 (person) only.
- From: https://github.com/Megvii-BaseDetection/YOLOX/releases/download/0.1.1rc0/yolox_nano.onnx
  (the ONNX export published with YOLOX release 0.1.1rc0), unmodified.
- SHA-256: `c789161ed43c8269fcd4e67c67eeeb4e80c622da2eb296a20bc6007bd18a0b7d`
- Size: 3,659,407 bytes.
- Licence: Apache License 2.0, Copyright (c) 2021-2022 Megvii Inc.
  Full text in `LICENSE-YOLOX` beside this file, copied from
  https://github.com/Megvii-BaseDetection/YOLOX/blob/main/LICENSE
- Input: `images`, float32 `[1, 3, 416, 416]`, pixel values 0-255 (no mean or
  standard-deviation scaling), the picture scaled to fit and placed top-left on
  a grey (114) square.
- Output: `output`, float32 `[1, 3549, 85]`: one row per grid cell over strides
  8, 16 and 32 (52x52 + 26x26 + 13x13). Each row is box centre and size
  (still relative to the cell), an objectness score and 80 class scores; both
  scores have already been through a sigmoid.

`src/sense/person.rs` embeds this file in the executable, so VISOR stays a
single `.exe`.
