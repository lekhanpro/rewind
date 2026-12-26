The landing page, plain files without a build step. It is served from the branch `gh-pages`, which holds this folder only:

    git subtree split --prefix site -b gh-pages && git push -f origin gh-pages

The film is made with `scripts/demo/run PATH/TO/rewind --only film`.
