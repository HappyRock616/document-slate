# Attribution

Third-party assets bundled in Document Slate (in addition to the upstream ArtCraft code and assets,
which keep their own ATTRIBUTION.md files in the WordSlate/GridSlate/DeckSlate/PageSlate folders).

| Asset | Author | Source | Licence |
|---|---|---|---|
| `assets/fonts/Audiowide-Regular.ttf` (app names on the start screen) | Brian J. Bonislawsky, Astigmatic (AOETI) | https://github.com/google/fonts/tree/main/ofl/audiowide | SIL Open Font License 1.1 (`assets/fonts/OFL.txt`); Reserved Font Name "Audiowide" |
| `assets/fonts/Inter-SemiBold.ttf` (labels inside upstream's icons) | Rasmus Andersson / The Inter Project Authors | copied from `WordSlate/assets/fonts/` (https://github.com/rsms/inter) | SIL Open Font License 1.1 (`assets/fonts/OFL-Inter.txt`) |
| Inter Regular, Bold, Italic and other styles (new Word documents, stand-in for Aptos) | Rasmus Andersson / The Inter Project Authors | built in by the Word engine from `WordSlate/assets/fonts/` (https://github.com/rsms/inter) | SIL Open Font License 1.1 (`assets/fonts/OFL-Inter.txt`) |
| `assets/models/text-detection.onnx` (OCR: finds words on page images) | Robert Knight, Ocrs models (trained on HierText) | https://github.com/robertknight/ocrs (`ocrs/examples/download-models.sh`; model card https://huggingface.co/robertknight/ocrs); SHA-256 `a917b23dbd9524b465df7e922641b3ff2981623df4ded5a0234004ef2fee7cfe` | CC-BY-SA-4.0 (https://creativecommons.org/licenses/by-sa/4.0/); unmodified |
| `assets/models/text-recognition.onnx` (OCR: reads the words it finds) | Robert Knight, Ocrs models (trained on HierText) | same as above; SHA-256 `86c145c2edb96c8caed5b1ebb8f44d706408922211451c309c625157dd6061c5` | CC-BY-SA-4.0 (https://creativecommons.org/licenses/by-sa/4.0/); unmodified |
| UI icons (`src/icons.rs`, drawn in code) | WordCraft contributors | copied from `WordSlate/crates/ui-egui/src/icons.rs` | MIT OR Apache-2.0 |
| App icon (`android/app/src/main/res/mipmap-*`) | Document Slate project | `Branding/Icon/` | Own artwork |
