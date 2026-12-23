#!/data/data/com.termux/files/usr/bin/bash
# Instalează recunoașterea vocii: whisper.cpp, compilat pe telefon, detectorul de voce Silero și
# modelul Whisper „small”. Versiunile și sumele de control sunt fixe. Nimic nu pleacă de pe telefon.

set -Eeuo pipefail
umask 077

DATA_DIR="${CLOUD_DATA_DIR:-$HOME/cloud-in-buzunar-data}"
# În models/: dosarul nu intră în pachetul de mutare (se poate descărca din nou).
TARGET="$DATA_DIR/models/speech"
VERSION="v1.9.6"
COMMIT="96ec4d9823e9d0211944172da35f9f29134af990"
SOURCE_URL="https://github.com/ggml-org/whisper.cpp"
VAD_URL="https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v6.2.0.bin"
VAD_SHA256="2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987"
MODEL_URL="https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin"
MODEL_SHA256="ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb"

die() {
    printf 'Eroare: %s\n' "$*" >&2
    exit 1
}

for program in clang curl git sha256sum; do
    command -v "$program" >/dev/null 2>&1 || die "$program lipsește. Rulează: pkg install clang curl git coreutils"
done

mkdir -p "$TARGET"
WORK="$(mktemp -d "$TARGET/.build-XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

fetch() {
    local url="$1" sum="$2" file="$TARGET/$3"
    if [ -f "$file" ] && printf '%s  %s\n' "$sum" "$file" | sha256sum -c --status; then
        printf '%s este deja descărcat.\n' "$3"
        return 0
    fi
    curl -fsSL --proto '=https' --retry 3 -o "$WORK/$3" "$url" || die "Descărcarea $3 a eșuat."
    printf '%s  %s\n' "$sum" "$WORK/$3" | sha256sum -c --status || die "$3 nu are suma de control așteptată."
    mv "$WORK/$3" "$file"
    printf '%s descărcat și verificat.\n' "$3"
}

build() {
    local source="$WORK/source" objects="$WORK/objects" features march
    git clone -q --depth 1 --branch "$VERSION" -c advice.detachedHead=false "${CLOUD_WHISPER_SOURCE:-$SOURCE_URL}" "$source" 2>/dev/null \
        || die "Descărcarea whisper.cpp a eșuat."
    [ "$(git -C "$source" rev-parse HEAD)" = "$COMMIT" ] || die "Codul whisper.cpp nu este versiunea verificată."
    features="$(grep -m1 '^Features' /proc/cpuinfo || true)"
    march="armv8-a"
    if [[ "$features" == *asimddp* ]] && [[ "$features" == *fphp* ]]; then
        march="armv8.2-a+dotprod+fp16"
    fi
    mkdir -p "$objects"
    sed -e 's/@GGML_VERSION@/1.0.0/; s/@GGML_BUILD_COMMIT@/cloud/; s/@[A-Z_]*@/cloud/g' \
        "$source/ggml/src/ggml-version.h.in" > "$objects/ggml-version.h"
    local -a flags=(
        -O3 -DNDEBUG -D_GNU_SOURCE "-march=$march" -fPIC -pthread -w
        -DGGML_USE_CPU -DGGML_USE_CPU_REPACK -DGGML_USE_LLAMAFILE
        "-DGGML_VERSION=\"1.0.0\"" "-DGGML_COMMIT=\"cloud\"" "-DWHISPER_VERSION=\"${VERSION#v}\""
        -I"$objects" -I"$source/include" -I"$source/ggml/include" -I"$source/ggml/src"
    )
    (
        cd "$source"
        printf '%s\n' ggml/src/{ggml.c,ggml.cpp,ggml-alloc.c,ggml-backend.cpp,ggml-backend-meta.cpp,ggml-backend-reg.cpp} \
            ggml/src/{ggml-backend-dl.cpp,ggml-opt.cpp,ggml-threading.cpp,ggml-quants.c,gguf.cpp} \
            ggml/src/ggml-cpu/*.c ggml/src/ggml-cpu/*.cpp ggml/src/ggml-cpu/{amx,tiled,llamafile}/*.cpp \
            ggml/src/ggml-cpu/arch/arm/{quants.c,repack.cpp} \
            src/whisper.cpp src/aneforge/whisper-aneforge.cpp examples/{common,common-ggml,common-whisper,grammar-parser}.cpp \
            examples/cli/cli.cpp examples/vad-speech-segments/speech.cpp > "$objects/list"
    )
    # shellcheck disable=SC2016
    export FLAGS="$(printf '%q ' "${flags[@]}")" OBJECTS="$objects" SOURCE="$source"
    # Prioritate mică și patru compilări deodată: serverul și înregistrarea au întâietate.
    nice -n 10 xargs -P 4 -I{} bash -c '
        eval "flags=($FLAGS)"
        case "$1" in *.c) c=(clang -std=c11) ;; *) c=(clang++ -std=c++17) ;; esac
        # Ambele dosare au un "common.h"; fiecare fișier îl vede doar pe al lui.
        case "$1" in examples/*) own="$SOURCE/examples" ;; *) own="$SOURCE/ggml/src/ggml-cpu" ;; esac
        "${c[@]}" "${flags[@]}" -I"$own" -c "$SOURCE/$1" -o "$OBJECTS/${1//\//_}.o"
    ' _ {} < "$objects/list" || die "Compilarea whisper.cpp a eșuat."
    local cli="$objects/examples_cli_cli.cpp.o" vad="$objects/examples_vad-speech-segments_speech.cpp.o"
    mv "$cli" "$objects/cli.main"
    mv "$vad" "$objects/vad.main"
    clang++ -pthread -o "$WORK/whisper-cli" "$objects/cli.main" "$objects"/*.o -ldl -lm
    clang++ -pthread -o "$WORK/whisper-vad" "$objects/vad.main" "$objects"/*.o -ldl -lm
    strip "$WORK/whisper-cli" "$WORK/whisper-vad"
    chmod 700 "$WORK/whisper-cli" "$WORK/whisper-vad"
    mv "$WORK/whisper-cli" "$WORK/whisper-vad" "$TARGET/"
    printf '%s\n' "$COMMIT" > "$TARGET/version"
}

fetch "$VAD_URL" "$VAD_SHA256" vad.bin
fetch "$MODEL_URL" "$MODEL_SHA256" small.bin
if [ -x "$TARGET/whisper-cli" ] && [ -x "$TARGET/whisper-vad" ] && [ "$(cat "$TARGET/version" 2>/dev/null)" = "$COMMIT" ]; then
    printf 'whisper.cpp %s este deja compilat.\n' "$VERSION"
else
    printf 'Compilez whisper.cpp %s (câteva minute)...\n' "$VERSION"
    build
    printf 'whisper.cpp %s este gata.\n' "$VERSION"
fi
