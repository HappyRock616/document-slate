# Document Slate

![Document Slate: office suite and document scanner for Android. One engine, barcodes everywhere, offline text recognition.](DocumentSlate/docs/images/hero.png)

A private office suite and document scanner for Android: **free, no ads, no tracking, no internet
permission, no generative AI.**

What makes it different:

- **One engine for five tools.** Word Slate (documents), Grid Slate (spreadsheets), Deck Slate
  (slides), Page Slate (PDF) and Scan Slate share one back end and the same libraries: they look
  and work alike, and the whole suite stays small.
- **Barcodes in every tool.** Insert QR, Data Matrix, Aztec, PDF417, Code 128/39, EAN-13 and UPC-A
  codes in any document, sheet, slide or PDF, and tap a code in any file to read it.
- **Scanning with offline text recognition.** Scan Slate finds the page, straightens it, snaps it
  to its paper size and turns it white; the text becomes selectable and searchable. Business cards
  become contacts. All of it runs on the phone.

| Tool       | For                                                        |
|------------|------------------------------------------------------------|
| Word Slate | Documents (.docx .odt .rtf .txt)                           |
| Grid Slate | Spreadsheets (.xlsx .xls .ods .csv)                        |
| Deck Slate | Presentations (.pptx .ppsx; opens .ppt)                    |
| Page Slate | PDF: select text, comments, forms, fill and sign, printing |
| Scan Slate | Pages and cards to searchable PDF, Word, slides or contacts |

Status: **0.3.0**, the same build on GitHub and in the Google Play closed test. Download the signed APK from [Releases](https://github.com/HappyRock616/document-slate/releases),
or add this repository to [Obtainium](https://github.com/ImranR98/Obtainium) for automatic updates.
Google Play testers: join [the test group](https://groups.google.com/g/document-slate-testers/about). Planned: F-Droid.

![Start screen, Scan Slate, text selection, business card to contact, barcodes](DocumentSlate/docs/images/gallery.png)

## Repository layout

```
DocumentSlate/   the Android app (Rust + egui, Gradle project in android/)
Branding/        app icon sources
WordSlate/       upstream engine (submodule: storytold/wordcraft)
GridSlate/       upstream engine (submodule: storytold/gridcraft)
DeckSlate/       upstream engine (submodule: storytold/deckcraft)
PageSlate/       upstream engine (submodule: storytold/printcraft)
craft-i18n/      spelling dictionaries (submodule: storytold/craft-i18n)
```

The document engines come unmodified from the open-source ArtCraft apps and are pinned to tested
commits as git submodules.

## Getting the code

```
git clone --recurse-submodules https://github.com/HappyRock616/document-slate.git
```

Already cloned without submodules? Run `git submodule update --init --depth 1`.

## Building

Full instructions: [BUILDING.md](DocumentSlate/docs/BUILDING.md). Roadmap: [ROADMAP.md](DocumentSlate/docs/ROADMAP.md). Publishing (GitHub, F-Droid): [PUBLISHING.md](DocumentSlate/docs/PUBLISHING.md).

In short, from `DocumentSlate/`:

```
./build-android.ps1      # debug build
./build-release.ps1      # size-optimised arm64 release
```

To install on a phone with `dev/phone-test.sh`, put `PHONE=<serial from adb devices>` in
`DocumentSlate/dev/local.env` (git-ignored).

## Credits and licence

Built on the ArtCraft open-source document engines (MIT OR Apache-2.0). This project is not
affiliated with ArtCraft; the ArtCraft names and logos are not used. Bundled fonts and icons are
credited in [DocumentSlate/ATTRIBUTION.md](DocumentSlate/ATTRIBUTION.md).

Document Slate's own code is licensed under MIT OR Apache-2.0, like the upstream code.
