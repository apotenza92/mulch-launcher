# Microsoft Store releases

When asked to release MulchLauncher, use the version tag and Microsoft Store workflow.

1. Bump Cargo.toml and Cargo.lock. Update the versioned release notes and check the description in packaging/store/listing/listing.md. Refresh the two library PNGs from the app when the UI has visibly changed. Review captures for private content. Regenerate icons with scripts/generate-icons.cjs when the source artwork changes.
2. Run `cargo test --workspace --locked` and `scripts\store-package.ps1`. In [Partner Center](https://partner.microsoft.com/en-us/dashboard/products/9N541CCDWDQH/overview), note the live version, start the update, upload the new MSIX under Packages and save after validation.
3. Open Store listings → Languages supported in packages → English (United States) in the draft. Run `node scripts/store-listing.cjs <live-version-tag>` from the repo and pass its stdout to preview_evaluate on that tab. This fills the description and release notes and returns preview_act uploads for changed PNGs.
4. Check Desktop is selected. Run each returned upload separately, waiting for the new image to finish loading before the next. For screenshots, remove the superseded desktop images after the replacements load and check the order. For icons, check each matching size slot. Preserve unrelated assets and captions. Save, then export listings from the overview to verify the saved notes and intended asset changes.
5. Commit the release, tag the version without a v prefix and push main and the tag. Submit the validated draft for certification. Check the status in Partner Center and report it.
