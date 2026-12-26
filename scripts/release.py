"""Validate locally. Publishing requires an explicit --publish with a new version."""
import argparse
from pathlib import Path
import re
import subprocess
import tomllib


def git(*args):
    return subprocess.check_output(["git", *args], text=True).strip()


def clean():
    if git("status", "--porcelain"):
        raise SystemExit("Commit or stash local changes before preparing a release.")


def run(*args):
    subprocess.run(args, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version", help="New X.Y.Z version without a v prefix")
    parser.add_argument("--publish", action="store_true", help="Commit, tag and push to origin")
    args = parser.parse_args()
    if not re.fullmatch(r"(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)", args.version):
        parser.error("Use a stable X.Y.Z version")
    manifest = Path("Cargo.toml")
    old_text = manifest.read_text(encoding="utf-8")
    old = tomllib.loads(old_text)["package"]["version"]
    if tuple(map(int, old.split("."))) >= tuple(map(int, args.version.split("."))):
        parser.error(f"Choose a version newer than {old}")
    clean()
    branch = git("symbolic-ref", "--short", "HEAD")
    tag = "v" + args.version
    if git("tag", "--list", tag):
        raise SystemExit(f"Tag {tag} already exists")
    run("cargo", "fmt", "--all", "--", "--check")
    run("cargo", "clippy", "--locked", "--profile", "nodebug", "--all-targets",
        "--all-features", "--", "-D", "warnings")
    run("cargo", "test", "--locked", "--profile", "nodebug", "--all-features")
    run("cargo", "xtask", "bundle")
    clean()
    if not args.publish:
        print(f"Validated {old}. Proposed {tag}. No changes or publication.")
        return
    if len(git("remote", "get-url", "--push", "--all", "origin").splitlines()) != 1:
        raise SystemExit("Expected a single release destination")
    if git("ls-remote", "--tags", "origin", f"refs/tags/{tag}"):
        raise SystemExit(f"Tag {tag} already exists on origin")
    new_text = old_text.replace(f'version = "{old}"', f'version = "{args.version}"', 1)
    manifest.write_text(new_text, encoding="utf-8", newline="\n")
    run("cargo", "update", "--workspace", "--offline")
    run("cargo", "xtask", "check-tag", tag)
    run("cargo", "xtask", "bundle")
    run("cargo", "test", "--locked", "--profile", "nodebug", "--all-features")
    subject = f"chore: Bump version to {tag}"
    run("git", "commit", "-m", subject, "--", "Cargo.toml", "Cargo.lock")
    run("git", "tag", "-a", tag, "-m", subject)
    run("git", "push", "--atomic", "--no-follow-tags", "origin",
        f"HEAD:refs/heads/{branch}", f"refs/tags/{tag}:refs/tags/{tag}")


if __name__ == "__main__":
    main()
