# Releasing

Publishing a GitHub release publishes the crates. The workflow in `.github/workflows/publish-crates.yml` runs when a release is published, and uploads `pdfc` and every `pdfc-*` crate to crates.io, in dependency order. Once it is [set up](#the-python-package), `.github/workflows/publish-python.yml` uploads the Python package to PyPI at the same time. The [npm package](#the-npm-package) has a workflow of its own too, `.github/workflows/publish-npm.yml`.

Publishing is permanent. A version on crates.io can be yanked, which hides it from new projects, but never removed or uploaded again. That is why the workflow checks and builds everything before the first upload.

## One-time setup

The workflow signs in to crates.io with an API token kept as a repository secret. Nobody else needs to see the token, and it should never be pasted into an issue, a chat or a commit.

1. On crates.io, open **Account Settings → API Tokens → New Token**.
   - **Scopes:** `publish-new` and `publish-update`, nothing else.
   - **Crates:** `pdfc` and `pdfc-*`, so the token can't touch any other crate.
   - **Expiration:** your choice. When it expires, the publish step fails with a sign-in error and uploads nothing; make a new token and replace the secret.
2. On GitHub, open the repository's **Settings → Secrets and variables → Actions → New repository secret**. Name it `CARGO_REGISTRY_TOKEN` and paste the token as its value.

Secrets are not given to workflows that run for pull requests from forks, and this workflow runs only for a published release or when someone with write access starts it by hand.

### Why a token and not Trusted Publishing

crates.io can also accept uploads from a named GitHub workflow with no stored token (Trusted Publishing). Two things make it a poor fit today: it is set up crate by crate in each crate's settings, and it can't publish a crate for the first time. This workspace has more than thirty crates and gains new ones often, so each release with a new crate would need a token anyway. A crate can be moved to Trusted Publishing later without changing how a release is made.

## Making a release

1. **Set the version.** In the root `Cargo.toml`, change `version` under `[workspace.package]` and every `version` under `[workspace.dependencies]` to the new number, then refresh the lock file:

   ```sh
   sed -i 's/version = "0.1.0"/version = "0.1.1"/' Cargo.toml   # old and new version
   cargo update --workspace
   python3 scripts/publish-crates.py --check

   sed -i 's/^version = "0.1.0"/version = "0.1.1"/' bindings/python/Cargo.toml
   (cd bindings/python && cargo update --workspace)
   python3 scripts/check-python-package.py
   ```

   All crates and the Python package share one version, and the checks fail if one is left behind.
2. **Write the notes.** Add a section for the version at the top of `CHANGELOG.md`. Security fixes go first. Update any "not in the last release yet" remarks in `README.md` and `docs/`.
3. **Merge** that pull request into `main` once CI passes.
4. **Publish the release on GitHub.** On the repository's Releases page choose **Draft a new release**, create the tag `v` plus the version (for example `v0.1.1`) on `main`, paste the changelog section as the description and choose **Publish release**.

The workflow then starts by itself. It refuses to upload anything when the tag does not name the version in `Cargo.toml`, or when the tagged commit is not on `main`. A tag without the `v` works too.

## What the workflow does

1. Checks every crate that is not marked `publish = false`: the fields crates.io requires, and that each depends only on crates published at the same version.
2. Asks crates.io which crate versions it already has, and lists what is left to upload.
3. Packages and builds all crates the way crates.io users will get them. Nothing is uploaded until all of them build.
4. Uploads what is missing, each crate after the crates it depends on.

## When a run stops half way

Open the run under the repository's **Actions** tab and choose **Re-run jobs**. Crate versions that are already on crates.io are skipped, so the run uploads only what is left. Running it again when everything is up uploads nothing and succeeds.

crates.io limits how fast one account can publish, and the limit is tighter for crates it has never seen: at 0.1.0 it let a few through and then about one every ten minutes. When crates.io asks for a pause, the script waits and carries on by itself, so a release with many new crates can take a few hours without anything being wrong.

## Rehearsing

Under **Actions → Publish crates → Run workflow**, leave "Rehearse only" ticked. The run does steps 1 to 3 and uploads nothing. The same checks run on your own machine:

```sh
python3 scripts/publish-crates.py --plan      # what a release would upload
python3 scripts/publish-crates.py --dry-run   # package and build every crate
```

## Adding a crate

A new crate under `crates/` is published with the next release without further setup, as long as its `Cargo.toml` has a `description`, uses the workspace `license` (or names its own), and is listed under `[workspace.dependencies]` with the workspace version. Mark a crate that must never be published with `publish = false`. CI runs `scripts/publish-crates.py --check` on every pull request, so a crate that could not be published fails there and not on release day.

## The npm package

`.github/workflows/publish-npm.yml` runs for the same releases. It builds `pdf-common` with the version in `Cargo.toml`, tests it and uploads it to npm. It is independent of the crates: if one of the two fails, the other still goes out.

npm lets a workflow publish without a stored token (trusted publishing), but only a package that exists already. So the first version is published by hand. Until then the workflow builds and tests the package, says that npm isn't set up, uploads nothing and ends well, so that it doesn't get in the way of a release.

### Publishing the first version

It takes an npm account with two-factor authentication, Node.js 22.14 or later and npm 11.15 or later (`npm install -g npm@latest`).

1. Publish a GitHub release as above. Its **Publish npm package** run has the finished package under **Artifacts**, as `npm-package`. Download and unpack it.
2. Publish the file in it, and confirm with the second factor:

   ```sh
   npm login
   npm publish ./pdf-common-0.3.0.tgz --access public   # the version of the release
   ```

3. Let the workflow publish from now on:

   ```sh
   npm trust github pdf-common --repo megabyte0x/pdf-common --file publish-npm.yml --allow-publish
   ```

   npm wants a first release to follow within two days, or the setting expires. If that is too soon, do this step right before the next release.
4. Optional, once a release went out that way: on npmjs.com, under the package's **Settings → Publishing access**, choose to disallow tokens.

A version on npm can't be uploaded twice, and after 72 hours hardly be taken back.

### Later versions

Nothing to do: the release publishes them. A version that is on npm already is skipped, so the run can be repeated. To rehearse, choose **Actions → Publish npm package → Run workflow**, which never uploads to npm.

### Building it yourself

```sh
rustup target add wasm32-unknown-unknown
cd npm
npm ci
node scripts/build.mjs --pack   # build/pdf-common-<version>.tgz
node scripts/check-size.mjs
node --test test/node.test.mjs test/types.test.mjs   # needs qpdf, poppler-utils and mupdf-tools
npx playwright install chromium firefox webkit
node --test test/browser.test.mjs
```

## The Python package

`bindings/python` becomes `pdfc` on [PyPI](https://pypi.org). Its crate is marked `publish = false` and is outside the workspace, so it never goes to crates.io.

### One-time setup

Until this is done, a release skips PyPI and says so in the run of **Publish Python package**. The crates are not affected.

1. Sign in to PyPI and open **Your account → Publishing → Add a new pending publisher → GitHub**. Enter:
   - **PyPI project name:** `pdfc`
   - **Owner:** `megabyte0x`
   - **Repository name:** `pdf-common`
   - **Workflow name:** `publish-python.yml`
   - **Environment name:** `pypi`
2. On GitHub, open the repository's **Settings → Secrets and variables → Actions → Variables → New repository variable**. Name it `PUBLISH_TO_PYPI` and give it the value `true`.

There is no token: PyPI takes uploads from this workflow in this repository and from nowhere else. A pending publisher does not reserve the name. Somebody else can still take `pdfc` until the first upload.

To approve each upload by hand, open **Settings → Environments → pypi** and add yourself as a required reviewer.

### What a release does

The workflow checks that the commit is on `main` and that the tag names the version. It builds the five wheels, tests each of them on its own system with the oldest and the newest Python, and uploads them only if all tests pass. Running it again skips wheels that are already there. As on crates.io, a version can never be uploaded twice.

**Actions → Publish Python package → Run workflow**, with "Rehearse only" ticked, does all of it but the upload.
