# The docs as a website, and what holds them to the code.
{
  pkgs,
  # `rextile`, whose commands they list.
  binary,
}:
let
  inherit (pkgs) lib;

  site = pkgs.runCommand "rextile-docs" { nativeBuildInputs = [ pkgs.mdbook ]; } ''
    mdbook build --dest-dir $out ${
      lib.fileset.toSource {
        root = ../.;
        fileset = lib.fileset.unions [
          ../book.toml
          ../docs
        ];
      }
    }
  '';
in
{
  inherit site;

  # Links to other sites aren't followed: a build has no network.
  check =
    pkgs.runCommand "rextile-docs-check"
      {
        nativeBuildInputs = [ pkgs.lychee ];
        # It won't start without certificates, even offline.
        SSL_CERT_FILE = "${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt";
      }
      ''
        # The page for a missing address has links from the site's root.
        lychee --offline --include-fragments --no-progress --exclude-path 404.html \
          --root-dir ${site} ${site}

        commands=$(${binary}/bin/rextile --help |
          sed -n '/^Commands:/,/^$/s/^  \([a-z][a-z-]*\).*/\1/p' | grep -vx help)
        missing=0
        for command in $commands; do
          grep -qE "^\| \`rextile ([a-z]+/)*$command[] \`/]" ${../docs/commands.md} && continue
          echo "docs/commands.md lacks: rextile $command"
          missing=1
        done
        ((missing == 0))
        touch $out
      '';
}
