# Bundled font

`unifont.z` holds every glyph of the Basic Multilingual Plane from GNU Unifont 15.1.05,
packed and compressed by `examples/build_font.rs` (from the MIT-licensed `unifont` crate).
The reference renderer uses it for titles, labels and glyph marks, so covers render the
same text in every language on every machine.

GNU Unifont is © Roman Czyborra, Paul Hardy, Qianqian Fang, Andrew Miller, Johnnie Weaver,
David Corbett, Nils Moskopp, Rebecca Bettencourt and others. It is dual-licensed under the
SIL Open Font License 1.1 and the GNU General Public License version 2 or later with the
GNU font embedding exception. PixelLang uses it under the SIL Open Font License 1.1, which
allows bundling and embedding the font in software.
https://unifoundry.com/unifont/
