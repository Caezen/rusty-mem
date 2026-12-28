# potion-base-8M.bin

The search-by-meaning model, compiled into the program.

- Source: <https://huggingface.co/minishlab/potion-base-8M>
- Revision: `bf8b056651a2c21b8d2565580b8569da283cab23`
- Licence: MIT, copyright MinishLab
- Changes: weights rounded to signed 8-bit values with one scale per row, and the vocabulary
  sorted by bytes. The file layout is described in `tools/build_model.py`.

## Rebuilding

```
pip install model2vec
python tools/build_model.py
```

This also rewrites `tests/embed_fixtures.json`, the original model's vectors for a few sample
texts. A new model needs a new `MODEL_ID` in `src/embed.rs`, so that stored vectors are rebuilt.

## MIT licence of the model

Copyright (c) MinishLab

Permission is hereby granted, free of charge, to any person obtaining a copy of this software
and associated documentation files (the "Software"), to deal in the Software without
restriction, including without limitation the rights to use, copy, modify, merge, publish,
distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the
Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or
substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING
BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
