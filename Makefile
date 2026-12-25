.PHONY: demo payroll-testnet exit-testnet mainnet testnet-build rehearse-testnet build test costs vault-costs vault-fixtures client-test bench counts fees kernels poseidon testnet vault-testnet

# The mainnet vault and verifier from this commit, checked (no direct two-input send) and
# recorded in deploy/mainnet/build.json with their hashes. Nothing is deployed.
mainnet:
	python3 tools/mainnet_build.py

# The same source with the `testnet` feature: must give the code deployed on testnet.
testnet-build:
	python3 tools/mainnet_build.py --testnet

# The mainnet build on testnet: fresh verifiers, then both payment flows with real proofs.
rehearse-testnet:
	tools/rehearse-testnet.sh

# The contract tests load the built wasm (contractimport), so build first.
build:
	stellar contract build --package gloam-pq-verifier
	stellar contract build --package gloam-pq-bench
	stellar contract build --package gloam-vault
	stellar contract build --package gloam-exit
	stellar contract build --package gloam-exit-factory

test: build
	cargo test --release -- --test-threads 1

# Per-circuit cost, staged flow and tamper tests against the wasm, with the numbers printed.
costs: build
	cargo test --release -p gloam-pq-verifier --test wasm -- --nocapture --test-threads 1

# The vault's flows and refusals on real proofs, with each path's cost printed.
vault-costs: build
	cargo test --release -p gloam-vault -- --nocapture --test-threads 1

# Real proofs for the vault tests, for the addresses the test environment gives (needs Node 24).
vault-fixtures: build
	cargo test --release -p gloam-vault --test vault write_setup -- --ignored
	cd tools/client && npm ci && node src/fixtures.ts

client-test:
	cd tools/client && npm ci && npm test

# Host functions versus wasm, and the cost of each verifier phase.
bench: build
	cargo test --release -p gloam-pq-bench -- --nocapture --test-threads 1

# Field operation counts per verification (native).
counts:
	cargo test --release -p gloam-pq-verify --features count --test count -- --nocapture

fees:
	python3 tools/fees.py limits/mainnet-settings.json

kernels:
	python3 tools/gen_mont.py > crates/gloam-pq-verify/src/mont.rs

# circomlib's Poseidon constants for the vault (Rust) and the client (TypeScript).
poseidon:
	python3 tools/poseidon_params.py

# Deploy on testnet and verify the real proofs there (throwaway identity, testnet only).
testnet: build
	tools/testnet.sh

# Deploy the vault on testnet and run shield, private send and cash out with real proofs.
vault-testnet: build
	cd tools/client && npm ci && node src/cli.ts testnet

# Pay 25 people with one proof on testnet: a fresh vault, throwaway keys, every line opened.
payroll-testnet: build
	cd tools/client && npm ci && node src/experiment-payroll.ts testnet

# From a private balance to Arc testnet through Circle, and back: a fresh vault, throwaway keys.
exit-testnet: build
	cd tools/client && npm ci && node src/experiment-exit.ts testnet run

# The whole demo: a private payment, a payroll for 25 people, and another network and back.
demo: vault-testnet payroll-testnet exit-testnet
