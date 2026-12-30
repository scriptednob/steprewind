# steprewind

[![ci](https://github.com/scriptednob/steprewind/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/scriptednob/steprewind/actions/workflows/ci.yml)
[![release](https://img.shields.io/github/v/release/scriptednob/steprewind)](https://github.com/scriptednob/steprewind/releases/latest)
[![dependency status](https://deps.rs/repo/github/scriptednob/steprewind/status.svg)](https://deps.rs/repo/github/scriptednob/steprewind)
[![npm](https://img.shields.io/npm/v/steprewind)](https://www.npmjs.com/package/steprewind)
[![crates.io](https://img.shields.io/crates/v/steprewind)](https://crates.io/crates/steprewind)
[![npm downloads](https://img.shields.io/npm/dm/steprewind)](https://www.npmjs.com/package/steprewind)
[![rust version](https://img.shields.io/crates/msrv/steprewind)](Cargo.toml)
[![license](https://img.shields.io/github/license/scriptednob/steprewind)](LICENSE)

## Table of Contents

- [About](#about)
- [Install](#install)
- [Commands](#commands)
- [GitHub Actions](#github-actions)
- [Limitations](#limitations)
- [License](#license)

## About

steprewind is a command-line debugger for shell scripts. It runs a script one step at a time and stops at a prompt when something fails. If you have a slow build or setup script, you can fix the broken line and keep going without starting over from line 1.

A step is normally one line, but a whole `if` block or function also counts as one.

```console
$ steprewind run build.sh
saved 1 files (0.0 MB) from /home/me/demo in 0.0s
[1/4] VERSION=1.2.0
[2/4] mkdir -p dist
[3/4] tar -czf app-$VERSION.tar.gz dist
[4/4] cp app-$VERSION.tgz latest.tar.gz
cp: cannot stat 'app-1.2.0.tgz': No such file or directory

step 4/4 failed with exit code 1 after 0.0s
  build.sh:4: cp app-$VERSION.tgz latest.tar.gz
type :help to see what you can do
steprewind(4)> :edit
edit> cp app-$VERSION.tar.gz latest.tar.gz
back to before step 4, 0 paths restored in 0.0s
[4/4] cp app-$VERSION.tar.gz latest.tar.gz

all 4 steps finished

you edited:
  line 4: cp app-$VERSION.tar.gz latest.tar.gz
save to build.sh? [Y/n] y
saved build.sh
```

## Install

npm (Node 14.18 or newer):

```sh
npm install -g steprewind
```

Cargo (Rust 1.89 or newer):

```sh
cargo install steprewind
```

Binaries and installers are on the [releases page](https://github.com/scriptednob/steprewind/releases/latest).

You need bash 3.2 or newer, which macOS already has. On Windows, steprewind uses the bash that comes with [Git for Windows](https://gitforwindows.org).

## Commands

```console
steprewind(4)> :help
  :s,  :steps                 list the steps
  :d,  :diff [n]              show the files and variables step n changed
  :rw, :rewind <n>            restore files and variables to before step n
  :r,  :retry                 rewind the current step and run it again
  :e,  :edit                  change the current step, then rewind it and run it
  :c,  :continue [--break n]  run from the current position (skips a failed step)
  :q,  :quit                  stop and leave the files as they are
  :h,  :help                  show this list
```

steprewind deletes its copies of your files when a run ends. Use `--keep` if you want to look through them afterwards:

```sh
steprewind run --keep build.sh
```

They're saved in `.steprewind/kept-1`, as your files were before each step. The next run with `--keep` goes in `kept-2`.

`steprewind gc` deletes the kept runs in the current directory, along with anything left behind by a run that was killed.

## GitHub Actions

You can also run a job from a workflow file on your own computer:

```sh
steprewind run .github/workflows/ci.yml --job test
```

You get the same prompt as with a script. If you edit a `run` step, steprewind asks at the end whether to save the change to the workflow file.

For a `uses` step, steprewind downloads the action from GitHub and runs it. It asks first, because some actions install things on your computer and rewinding won't uninstall them. Most actions are written in JavaScript and need [Node](https://nodejs.org).

Use `--matrix os=ubuntu-latest` to pick from a job's matrix. To pass a secret, set an environment variable with the same name.

Docker actions don't work, and neither do jobs that use containers or call another workflow. `actions/cache` and `actions/upload-artifact` are skipped because they need GitHub's servers.

## Limitations

steprewind only snapshots the directory you run it from. Changes made outside that directory or in a database stay after a rewind.

Every step runs in a new bash. Variables, functions and background jobs still work across steps, and so does `exec > log`. A file opened for reading with `exec 3< file` closes when its step ends, and so does a `coproc`.

While a script runs, steprewind copies files into `.steprewind`. That can take up a lot of disk space in a large repo, so put folders like `node_modules` or `target` in `.steprewindignore`.

## License

[MIT](LICENSE)