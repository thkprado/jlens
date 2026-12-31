# The images that a release is built with, each at its digest: the same one in every run until a
# commit changes it. Nothing is built here. They are in this file because Dependabot reads none
# that a workflow names (.github/dependabot.yml), and not under .github because GitHub refused the
# pull request that Dependabot made for it there.
#
# The wheels and the JAR's Linux libraries are built and tested in the first five (wheels.yml,
# jar.yml). A job takes one by its stage, `docker build --target <stage> containers`, and
# mounts the runner's Rust in it: none of them gives its own.

# glibc 2.28: the wheels and the JAR's libraries for glibc, on x86-64 and on ARM64.
FROM quay.io/pypa/manylinux_2_28:2026.12.26-1@sha256:65a081f07054ea1614ec97c884c6b4f35cdca4d8f60b6c8ef0cad2cbd820acf9 AS glibc

# musl's compiler on Ubuntu, one image for each processor: the wheels for musl.
FROM ghcr.io/rust-cross/rust-musl-cross:x86_64-musl@sha256:3f1010eb48311dfde5d51f011163451940af34bd317355c4a8652ce6b4b61051 AS musl-x86_64
FROM ghcr.io/rust-cross/rust-musl-cross:aarch64-musl@sha256:02e790506c5f15a533bc05b3af8719b16a8a2314480f6f0fdc0166432035d9b4 AS musl-aarch64

# Alpine with its C compiler, which can also run what it builds: the JAR's libraries for musl. Its
# own Rust, which its tag's version is, goes unused.
FROM rust:1.100.1-alpine@sha256:1906bb6dd3d6de828a5b0707f06fb35c1f1de4e79c3bceb0193df54e7caa6d32 AS alpine-gcc

# Where the wheels and the JAR for musl are tested: the oldest Alpine that has a JDK 25. The JAR's
# libraries are built in a newer one, and musl gives its symbols no version, so only an older one
# tells that they ask for nothing new. Dependabot moves its patch alone.
FROM alpine:3.23.8@sha256:469c9ea410b9215eaee7976ba6c0639039b444be8e5d638f7abbada189971eb2 AS alpine

# What builds the command's own image and pushes it to ghcr.io. release.yml reads this line.
FROM moby/buildkit:v0.35.2@sha256:806a47f64ca083ba5729962932a9a5221cce2caf09948e20e671161835091f0c AS buildkit
