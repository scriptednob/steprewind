# steprewind

[![ci](https://github.com/scriptednob/steprewind/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/scriptednob/steprewind/actions/workflows/ci.yml)
[![release](https://img.shields.io/github/v/release/scriptednob/steprewind)](https://github.com/scriptednob/steprewind/releases/latest)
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

A step is normally one line. Whole `if` blocks and functions are treated as one step too.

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

Requires bash 3.2+. macOS ships with a compatible version. On Windows, steprewind uses bash from [Git for Windows](https://gitforwindows.org).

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

## GitHub Actions

You can also run a job from a workflow file on your own machine:

```sh
steprewind run .github/workflows/ci.yml --job test
```

Each step in the job becomes a step you can rewind, edit or retry. If you edit a `run` step, you can save the change back to the workflow file.

`uses` steps download the real action and run it. steprewind asks first, because an action can install things on your machine and a rewind won't remove them. JavaScript actions need [Node](https://nodejs.org).

If the job has a matrix, pick a combination with `--matrix os=ubuntu-latest`. Secrets are read from environment variables with the same name.

Docker actions, service containers and reusable workflows don't work. Steps that need GitHub's servers, like `actions/cache` and `actions/upload-artifact`, are skipped.

## Limitations

steprewind only snapshots the directory you run it from. Changes made outside that directory or in a database stay after a rewind.

While a script runs, files are copied into `.steprewind`. In a large repo that can take up a lot of disk space, so put folders like `node_modules` or `target` in `.steprewindignore`.

## License

[MIT](LICENSE)