The landing page, plain files without a build step. It is served from the branch `gh-pages`, which holds this folder only:

    git subtree split --prefix site -b gh-pages && git push -f origin gh-pages

Scrolling is time on it: every scene draws one moment, and that depends on nothing but where the page stands. `page.js` has the scenes, `pond.js` is the koi pond, drawn by a worker.

- The companions in `crew/` are the frames of the program: `cargo run -p rw-buddy --example sprites -- site/crew`.
- The film is made with `scripts/demo/run PATH/TO/rewind --only film`.
- Typefaces in `type/`: Google Sans Flex and Adwaita Mono, cut down to the letters needed, both under the SIL Open Font License (`type/OFL.txt`).
- To look at it: `python3 -m http.server -d site`.
