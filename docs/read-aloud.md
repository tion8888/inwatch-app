# Reading messages aloud

Every message can be read aloud by a voice on the device. Each word is marked on the page as it is spoken. Nothing that is read is sent anywhere.

## Parts

| Part | Where | Shared with other platforms |
|---|---|---|
| Sentences, words, and how figures, dates and addresses are said | `crates/inwatch-core/src/speech.rs` | All, through the bridge |
| Taking the text from a page and marking words | the script in `mac/Sources/InWatch/ReadAloud.swift` | Any browser view with the CSS highlight feature |
| Voices, player and timing | `apple/ReadAloud`, and `apple/KokoroLite` for the iPhone | iOS |
| Buttons and player bar | `mac/Sources/InWatch/ReadAloud.swift`, `ios/InWatch/AloudBar.swift` | No |

A voice is added by implementing `Voice`: it gets a phrase and returns sound with the time each word starts. Windows and Android need their own voice and player. The same Kokoro model also exists for them, but that has not been tried here.

## Voices

"Most natural available" is the default. It means Kokoro for English once it is downloaded, and otherwise the best Apple voice for the language of the message. The player shows the name of the voice that is heard, which differs from the chosen one when that one cannot read the language. A text too short to tell its language is read in the Mac's own. Choosing another voice is heard at once: from the current word, or from the start if the message had ended.

| Voice | License | Notes |
|---|---|---|
| [Kokoro-82M](https://huggingface.co/hexgrad/Kokoro-82M), run by [FluidAudio](https://github.com/FluidInference/FluidAudio) 0.18.8 | Model and code: Apache 2.0 | English. About 240 MB, downloaded from Hugging Face when the person asks for it. |
| Apple's Premium and Enhanced voices | Part of the system | Many languages. More can be added in System Settings. |

- **Siri's voices** are not offered to other apps by Apple.
- **Not chosen:** [Phonon](https://github.com/gradium-ai/xn-ptts) does not say when each word is spoken. Piper is GPL, which would bind the whole app.
- **FluidAudio's own number reader is left out.** It would bring a second copy of the Rust runtime, and the core has to know which written word each spoken word belongs to.
- **iPhone:** the same model runs in another way there, described below, because Core ML can end the whole app on iOS 26 and 27 ([issue 889](https://github.com/FluidInference/FluidAudio/issues/889)), and the app cannot catch that.

## Kokoro on the iPhone

`apple/KokoroLite` runs Kokoro with [ONNX Runtime](https://github.com/microsoft/onnxruntime) (MIT) on the processor only. Neither Core ML nor ONNX Runtime's reports to Microsoft are part of that build.

- **Engine:** `apple/KokoroLite/onnxruntime/build.sh` builds version 1.32.0 from Microsoft's source, with only the calculations this model needs. `ios/build.sh` calls it, and it does nothing if the result is there. Microsoft's last package for Apple, 1.24.2, is three times slower with this model.
- **Files:** 107 MB, downloaded from Hugging Face when the person asks for it. Each is fixed to one version and checked. They are the model with 8-bit numbers, a dictionary, a small model that guesses how unknown words sound, and four voices, all Apache 2.0.
- **From words to sounds:** `English.swift` follows FluidAudio's rules, so that words sound as they do on the Mac. The dictionary is the same. Only the guesser is another one, because FluidAudio's needs Core ML.
- **If it fails:** when memory is short or the voice gives an error, an Apple voice reads on. If InWatch ends while the voice is at work, Apple's voices are used from then on, and the player offers to try again.
- **Licenses:** the notices are in `Sources/KokoroLite/Notices`, and the iPhone app shows them under Accounts and Sync, Licenses. The Mac app has those that apply to it in its Help menu. `scripts/licenses.sh` updates the ones for the Rust libraries and FluidAudio.
- **Not in the apps:** FluidAudio's package also has data for its LuxTTS voice, which comes from a GPL program. `mac/build.sh` does not copy that data, and must not.
- **Memory:** about 260 MB at rest and up to 600 MB while speaking, measured on a Mac. Long sentences are made in parts to stay below that.
- **In the background** it works at about 60 percent of one core, because iOS ends apps that use much more there.

## Behavior

- Earlier messages quoted below an answer are not read. Forwarded messages are.
- Web addresses are read as their site only.
- Skipping counts seconds of speech at normal speed. The clock shows time at the chosen speed.
- Clicking a word goes there. The page follows the voice, unless the person has scrolled away.
- The model is released from memory two minutes after reading stops, and on an iPhone after half a minute.

## Tests

- `cargo test -p inwatch-core --lib speech`
- `swift test` in `apple/ReadAloud`. With `KOKORO_FOLDER` set to a folder for the model, it also checks Kokoro's word times against the sound.
- `swift test` in `apple/KokoroLite`, after `onnxruntime/build.sh`. With `KOKORO_LITE_FOLDER` set to a folder for the files, it also checks the voices.
- `ios/test.sh` with `INWATCH_VOICES` set to such a folder also runs `testNaturalVoice`.
- `mac/build.sh test`

## Known limits

- Kokoro has not been measured on an iPhone yet, only on a Mac and in the simulator.
- After the voice is changed, the clock starts again at the current word, so "back 10 seconds" cannot go before it. The same happens after a click on a word more than about 90 seconds ahead.
- Kokoro takes about 10 seconds to start once after InWatch is updated. Afterwards the first sound comes in about a second.
- Day and month are ambiguous in dates such as 1/8/2027. Kokoro reads them the American way.
