#!/usr/bin/env bash
set -euo pipefail

usage() {
  echo "Usage: ./scripts/release.sh <patch|minor|X.Y.Z>"
  exit 1
}

[ $# -eq 1 ] || usage
ARG="$1"

BRANCH="$(git branch --show-current)"
if [ "$BRANCH" != "main" ]; then
  echo "Error: switch to 'main' before releasing (current: $BRANCH)."
  exit 1
fi

if ! git diff --quiet || ! git diff --cached --quiet; then
  echo "Error: working tree has uncommitted changes."
  exit 1
fi

CUR_VERSION="$(sed -n 's/^version = "\([0-9][0-9]*\.[0-9][0-9]*\.[0-9][0-9]*\)"$/\1/p' Cargo.toml | head -n 1)"
if [ -z "$CUR_VERSION" ]; then
  echo "Error: could not read current version from Cargo.toml."
  exit 1
fi

IFS='.' read -r MAJOR MINOR PATCH <<< "$CUR_VERSION"
case "$ARG" in
  patch)
    NEW_VERSION="${MAJOR}.${MINOR}.$((PATCH + 1))"
    ;;
  minor)
    NEW_VERSION="${MAJOR}.$((MINOR + 1)).0"
    ;;
  *)
    if ! [[ "$ARG" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
      usage
    fi
    NEW_VERSION="$ARG"
    ;;
esac

TAG="v${NEW_VERSION}"
if git rev-parse "$TAG" >/dev/null 2>&1; then
  echo "Error: tag $TAG already exists."
  exit 1
fi

echo "Releasing komodomon ${CUR_VERSION} -> ${NEW_VERSION} (${TAG})..."
sed -i '' "s/^version = \"${CUR_VERSION}\"/version = \"${NEW_VERSION}\"/" Cargo.toml

cargo test

git add Cargo.toml Cargo.lock
git commit -m "release: ${TAG}"
git tag -a "$TAG" -m "release: ${TAG}"
git push origin main --follow-tags

echo
echo "Pushed ${TAG}!"
echo "Track build & Homebrew tap update: https://github.com/palmachris7/komodomon/actions"
echo "Once finished, run: brew update && brew upgrade komodomon"
