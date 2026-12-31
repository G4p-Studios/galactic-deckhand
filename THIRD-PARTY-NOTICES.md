# Third-Party Notices

Galactic Deckhand's own source code is licensed under the MIT License. See `LICENSE`.

This file covers code and libraries in Galactic Deckhand that come from other projects. Their original licences still apply to them.

## Pubseed and Pubsplash

`crates/deckhand-app/src/acc.rs` and `crates/deckhand-app/src/speech.rs`, which make controls read properly with screen readers and speak through the running one, came from Pubseed, an AudioPub client, as did the decoder for AudioPub's page data in `crates/deckhand-audiopub/src/parse.rs` and the way credentials are stored. Pubseed is under the MIT License, Copyright (c) 2026 Seediffusion and contributors:
https://github.com/seediffusion/pubseed

Pubseed adapted the screen reader code from Pubsplash:
https://github.com/cha0t1cnu3tral/pubsplash

Pubsplash is licensed as follows:

```
MIT License

Copyright (c) 2026 Brandon Cross

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## wxWidgets

Galactic Deckhand's interface is built on wxWidgets, which is compiled into the program through wxDragon. wxWidgets is distributed under the wxWindows Library Licence, an LGPL variant with an exception that allows programs built with it to be distributed under their own terms.

Project:
https://www.wxwidgets.org

## Symphonia

Audio is decoded by Symphonia, used through rodio. Symphonia is licensed under the Mozilla Public License 2.0, and Galactic Deckhand uses it unmodified. Its source is available at:
https://github.com/pdeljanov/Symphonia

## Prism

Galactic Deckhand speaks to NVDA and JAWS through Prism, which is compiled into the program through the prismer crate. Prism is licensed under the Mozilla Public License 2.0, and Galactic Deckhand uses it unmodified. Its source, with the licences and notices of the projects it includes in turn, is available at:
https://github.com/ethindp/prism

## whisper.cpp

Speech is turned into words on the PC by whisper.cpp and the ggml library in it, which are compiled into the program through whisper-rs. Both are under the MIT License, Copyright (c) 2023-2024 The ggml authors:
https://github.com/ggml-org/whisper.cpp

The Whisper models, which are only downloaded when asked for, are by OpenAI, under the MIT License:
https://github.com/openai/whisper

## Rust crates

Galactic Deckhand depends on a number of other Rust crates, listed in `Cargo.toml` and `Cargo.lock`. Each is used under its own licence, almost all of them MIT, Apache-2.0, or a choice between the two. Where a crate offers more than one licence, Galactic Deckhand uses it under MIT or Apache-2.0.
