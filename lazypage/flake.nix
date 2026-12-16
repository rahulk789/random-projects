{
  description = "lazypage: lazy file and memory paging with a sched_ext scheduler";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-25.05";

  outputs = { self, nixpkgs }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
    in {
      devShells.${system}.default = pkgs.mkShell {
        # The Nix cc wrapper's hardening flags break `clang -target bpf`.
        hardeningDisable = [ "all" ];
        nativeBuildInputs = with pkgs; [ cargo rustc rustfmt clippy clang bpftools pkg-config ];
        buildInputs = with pkgs; [ elfutils zlib ];
      };
    };
}
