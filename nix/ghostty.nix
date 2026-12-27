# libghostty-vt for the ghostty-vt crate, built offline from its official release.
# The version must match the ghostty-vt-sys version in Cargo.lock (0.9.0+ghostty-vt.1.0.1).
{
  /**
    type: pkgs :: Pkgs
  */
  pkgs,
  zig,
}:
let
  version = "1.0.1";
  release = "https://release.files.ghostty.org/libghostty-vt/${version}";
  source = pkgs.fetchzip {
    url = "${release}/libghostty-vt-${version}.tar.gz";
    hash = "sha256-zGuLawiLRplgXoWllDefbR+QYoEiS0MhHG+EKWFFMjI=";
  };
  # Zig packages, laid out for `--system`.
  deps = pkgs.fetchzip {
    url = "${release}/libghostty-vt-${version}-deps.tar.gz";
    hash = "sha256-bqi6TjqxfMtLYyStfHeqZBPsapfdJHVT3ILxL7u+kEQ=";
  };

  # libghostty-vt built once, the way ghostty-vt-sys's build script would build it.
  lib = pkgs.stdenvNoCC.mkDerivation {
    pname = "libghostty-vt";
    inherit version;
    src = source;
    nativeBuildInputs = [
      zig
      pkgs.removeReferencesTo
    ];
    dontConfigure = true;
    dontInstall = true;
    buildPhase = ''
      export ZIG_GLOBAL_CACHE_DIR="$TMPDIR/zig-global"
      zig build -Demit-lib-vt -Doptimize=ReleaseFast -Dsimd=true \
        -Dtarget=${pkgs.stdenv.hostPlatform.parsed.cpu.name}-linux-gnu -Dcpu=baseline \
        -Dversion-string=${version} -Dlib-version-string=${version} \
        -Demit-xcframework=false -Demit-themes=false \
        --prefix "$out" --cache-dir "$TMPDIR/zig-cache" --system ${deps}

      # ghostty-vt-sys adds link paths only from `-L`; Zig's file names the archive by path.
      substituteInPlace "$out/lib/pkgconfig/libghostty-vt-static.pc" \
        --replace-fail 'Libs: ''${libdir}/libghostty-vt.a' 'Libs: -L''${libdir} -lghostty-vt'
    '';
    # Paths in its messages. What links it would need Zig and the sources with it.
    postFixup = ''
      find "$out/lib" -type f -exec remove-references-to -t ${zig} -t ${source} -t ${deps} {} +
    '';
    disallowedReferences = [
      zig
      source
      deps
    ];
  };
in
{
  inherit lib;

  # For any cargo build that compiles ghostty-vt-sys: with its `pkg-config` feature it links
  # `lib`, found by pkg-config's setup hook, instead of running Zig.
  inputs = {
    nativeBuildInputs = [ pkgs.pkg-config ];
    buildInputs = [ lib ];
  };
}
