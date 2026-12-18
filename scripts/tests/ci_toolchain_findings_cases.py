"""What the toolchain guard refuses and accepts in a workflow and a
Dockerfile.

Collected by `test_ci_toolchain_pin.py`, which imports the classes: the
file name keeps discovery from running them twice.
"""

from __future__ import annotations

import tempfile
import unittest

from pathlib import Path

from scripts.tests.ci_toolchain_workflow import parse
from scripts.tests.ci_toolchain_walk import findings
from scripts.tests.ci_toolchain_docker import dockerfile_findings, workflow_files
from scripts.tests.ci_toolchain_fixture import BASE, BASE_INSTALL, CD_FORMS, CHANNELS, CHECKOUT, COMPOSITE, DOCKERFILE_ENV_NIGHTLY, DOCKERFILE_FROM_THE_FILE, DOCKERFILE_NIGHTLY, DOCKERFILE_WITHOUT_THE_FILE, DOCKER_HEAD, EARLY, FUZZ_CACHE, FUZZ_ENV, FUZZ_INSTALL, GOOD, INSTALL, INSTALL_STEP, NEEDS_CASES, ONE_JOB, PIN_SITES, YAML_FORMS, _add_step, _channel, _has, _variant, _written_steps


class FindingsTests(unittest.TestCase):
    """The checker itself: silent on the right shape, loud on each wrong one."""

    def test_the_right_shape_is_silent(self) -> None:
        self.assertEqual([], findings(GOOD, "1.90"))

    def test_the_parser_sees_every_step_and_the_job_env(self) -> None:
        workflow = parse(GOOD)
        self.assertEqual(["py", "fuzz", "miri"], list(workflow.jobs))
        self.assertEqual(5, len(workflow.jobs["py"].steps))
        self.assertEqual("nightly", workflow.jobs["fuzz"].env["RUSTUP_TOOLCHAIN"])
        self.assertIn("pip install ./crates/velesdb-python", workflow.jobs["py"].steps[4].run)

    def test_the_failing_shape_is_refused(self) -> None:
        # What Python Integrations shipped: `stable` from the action's ref, then pip.
        found = _variant(
            "      - name: Install the toolchain rust-toolchain.toml pins\n        if: always()\n" + INSTALL,
            "      - uses: dtolnay/rust-toolchain@stable\n",
        )
        self.assertTrue(_has(found, "py: step 1 installs the action's ref"), found)
        self.assertTrue(_has(found, "py: step 3 reaches cargo"), found)
        self.assertTrue(_has(found, "py: step 4 reaches cargo"), found)

    def test_a_version_literal_is_refused(self) -> None:
        found = _variant(INSTALL, '        uses: dtolnay/rust-toolchain@stable\n        with:\n          toolchain: "1.90"\n')
        self.assertTrue(_has(found, "names toolchain '1.90'"), found)
        self.assertTrue(_has(found, "copies the toolchain version"), found)

    def test_a_rust_version_copy_is_refused(self) -> None:
        found = findings('env:\n  RUST_VERSION: "1.90"\n' + GOOD, "1.90")
        self.assertTrue(_has(found, "copies the toolchain version"), found)

    # Independent check (a): a cargo resolver setting is not a RUST_VERSION copy.
    def test_only_a_rust_version_key_or_reference_is_a_copy(self) -> None:
        resolver = "env:\n  CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS: fallback\n"
        self.assertEqual([], findings(resolver + GOOD, "1.90"))
        for copy in ('  RUST_VERSION: "1.89"', "  X: ${{ env.RUST_VERSION }}", "  X: $RUST_VERSION", "  X: ${RUST_VERSION}"):
            with self.subTest(copy=copy):
                self.assertTrue(_has(findings("env:\n" + copy + "\n" + GOOD, "1.90"), "copies the toolchain version"))

    def test_a_named_rustup_install_is_refused(self) -> None:
        found = _variant("install --no-self-update", "install 1.86 --no-self-update")
        self.assertTrue(_has(found, "names toolchain '1.86'"), found)
        self.assertTrue(_has(found, "py: step 3 reaches cargo"), found)

    def test_a_cargo_plus_version_is_refused(self) -> None:
        found = _variant("cargo +nightly fuzz", "cargo +1.86 fuzz")
        self.assertTrue(_has(found, "names toolchain '1.86'"), found)

    def test_a_build_before_the_install_is_refused(self) -> None:
        text = GOOD.replace(
            "      - uses: actions/checkout@v7\n",
            "      - uses: actions/checkout@v7\n      - run: cargo machete\n",
        )
        self.assertTrue(_has(findings(text, "1.90"), "py: step 1 reaches cargo"))

    def test_rust_cache_before_the_install_is_refused(self) -> None:
        text = GOOD.replace(
            "      - uses: actions/checkout@v7\n",
            "      - uses: actions/checkout@v7\n      - uses: Swatinem/rust-cache@v2\n",
        )
        self.assertTrue(_has(findings(text, "1.90"), "py: step 1 reaches cargo"))

    def test_a_nightly_job_that_leaves_the_file_in_charge_is_refused(self) -> None:
        self.assertEqual(
            [
                "fuzz: step 1 reaches cargo outside every checkout, on the runner's default toolchain",
                "fuzz: step 2 reaches cargo outside every checkout, on the runner's default toolchain",
            ],
            _variant(FUZZ_ENV, ""),
        )

    def test_a_nightly_pin_without_a_reason_is_refused(self) -> None:
        for comment in (
            "      # nightly: cargo-fuzz instruments with -Zsanitizer.\n",
            "      # nightly: Miri ships with nightly only; the override keeps every call on it.\n",
        ):
            with self.subTest(comment=comment):
                self.assertTrue(_has(_variant(comment, ""), "pins nightly without a comment"))

    def test_a_cache_holding_a_toolchain_is_refused(self) -> None:
        for path in ("~/.rustup", "~/.cargo/bin"):
            with self.subTest(path=path):
                self.assertTrue(_has(_variant("~/.cargo/git", path), "caches a toolchain path"))

    # Round 2, finding 1: every way of choosing a toolchain is a pin site.
    def test_every_way_of_naming_a_toolchain_is_refused(self) -> None:
        for snippet, name in PIN_SITES:
            with self.subTest(snippet=snippet):
                found = _add_step(snippet)
                self.assertTrue(_has(found, f"names toolchain {name!r}"), found)

    # Round 2, finding 2: a nightly exception holds only if nightly is installed first and said why.
    def test_the_nightly_exceptions_hold_to_what_they_claim(self) -> None:
        with self.subTest(case="rust-cache above the nightly install"):
            found = _variant(FUZZ_INSTALL + FUZZ_CACHE, "      - uses: Swatinem/rust-cache@v2\n" + FUZZ_INSTALL
                             + "      - run: cargo install cargo-fuzz\n")
            self.assertTrue(_has(found, "fuzz: step 0 reaches cargo on 'nightly' before installing it"), found)
        with self.subTest(case="cargo +nightly in a job that never installs nightly"):
            found = _add_step("      - run: cargo +nightly build\n")
            self.assertTrue(_has(found, "py: step 2 reaches cargo on 'nightly' before installing it"), found)
        with self.subTest(case="# TODO instead of the reason"):
            found = _variant("# nightly: cargo-fuzz instruments with -Zsanitizer.", "# TODO")
            self.assertTrue(_has(found, "pins nightly without a comment"), found)

    # Round 2, finding 4: steps at any indentation, and composite actions, are read.
    def test_steps_at_any_indentation_are_seen(self) -> None:
        self.assertEqual({"early": 2}, _written_steps(EARLY))
        self.assertEqual({"early": 2}, {name: len(job.steps) for name, job in parse(EARLY).jobs.items()})
        self.assertTrue(_has(findings(EARLY, "1.90"), "early: step 1 reaches cargo"))

    def test_a_composite_action_is_checked_like_a_job(self) -> None:
        found = findings(COMPOSITE, "1.90")
        self.assertTrue(_has(found, "installs the action's ref"), found)
        self.assertTrue(_has(found, "reaches cargo"), found)

    def test_workflow_files_reads_yaml_and_composite_actions(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            wanted = [".github/actions/setup/action.yml", ".github/actions/x/y/action.yaml",
                      ".github/workflows/a.yml", ".github/workflows/b.yaml"]
            for name in wanted + [".github/actions/setup/README.md", ".github/workflows/c.txt"]:
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                (root / name).write_text("x\n", encoding="utf-8")
            self.assertEqual(wanted, sorted(p.relative_to(root).as_posix() for p in workflow_files(root)))

    # Round 2, finding 5: a Dockerfile that builds the repository installs from the file too.
    def test_a_dockerfile_building_the_repository_without_the_file_is_refused(self) -> None:
        found = dockerfile_findings(DOCKERFILE_WITHOUT_THE_FILE, "1.90")
        self.assertTrue(_has(found, "rust-toolchain.toml"), found)

    def test_a_dockerfile_that_installs_from_the_file_is_silent(self) -> None:
        self.assertEqual([], dockerfile_findings(DOCKERFILE_FROM_THE_FILE, "1.90"))

    def test_a_nightly_dockerfile_must_say_why_and_name_nothing_else(self) -> None:
        self.assertEqual([], dockerfile_findings(DOCKERFILE_NIGHTLY, "1.90"))
        no_reason = DOCKERFILE_NIGHTLY.replace("# nightly: -Zbuild-std rebuilds std for this benchmark build.\n", "")
        self.assertTrue(_has(dockerfile_findings(no_reason, "1.90"), "pins nightly without a comment"))
        pinned = DOCKERFILE_NIGHTLY.replace("rustup default nightly", "rustup default 1.86")
        self.assertTrue(_has(dockerfile_findings(pinned, "1.90"), "names toolchain '1.86'"))

    # Round 2, finding 6: a build in another checkout needs that checkout's toolchain.
    def test_a_build_in_another_checkout_needs_that_checkouts_toolchain(self) -> None:
        wanted = "regression: step 3 reaches cargo before base/rust-toolchain.toml's toolchain is installed"
        self.assertTrue(_has(findings(BASE, "1.90"), wanted), findings(BASE, "1.90"))
        cd_base = _variant("        working-directory: base\n        run: cargo bench\n",
                           "        run: cd base && cargo bench\n", BASE)
        self.assertTrue(_has(cd_base, wanted), cd_base)
        self.assertEqual([], _variant("      - name: Baseline\n", BASE_INSTALL + "      - name: Baseline\n", BASE))


    # Round 3, finding 1: every channel that sets RUSTUP_TOOLCHAIN reaches the call it governs.
    def test_every_rustup_toolchain_channel_reaches_the_call_it_governs(self) -> None:
        for channel, (steps, index) in CHANNELS.items():
            with self.subTest(channel=channel):
                self.assertEqual([f"j: step {index} reaches cargo on 'nightly' before installing it"], _channel(steps))
        with self.subTest(channel="dockerfile-env"):
            self.assertEqual(["line 7 reaches cargo on 'nightly' before installing it"],
                             dockerfile_findings(DOCKERFILE_ENV_NIGHTLY, "1.90"))

    # Round 3, finding 2: outside every checkout there is no rust-toolchain.toml.
    def test_nothing_outside_a_checkout_counts_as_the_file(self) -> None:
        outside = "j: step 0 installs outside every checkout, so not rust-toolchain.toml's toolchain"
        before = ONE_JOB + "      - run: rustup toolchain install\n      - uses: actions/checkout@v7\n      - run: cargo build\n"
        self.assertEqual([outside, "j: step 2 reaches cargo before rust-toolchain.toml's toolchain is installed"],
                         findings(before, "1.90"))
        without = ONE_JOB + "      - run: rustup toolchain install\n      - run: cargo build\n"
        self.assertEqual([outside, "j: step 1 reaches cargo outside every checkout, on the runner's default toolchain"],
                         findings(without, "1.90"))

    # Round 3, finding 3: the reason names what the job runs on nightly, and belongs to its own step.
    def test_a_nightly_reason_names_what_the_job_runs_and_is_not_borrowed(self) -> None:
        cases = {
            "todo": _variant("# nightly: cargo-fuzz instruments with -Zsanitizer.", "# nightly: TODO"),
            "not run": _variant("# nightly: Miri ships with nightly only; the override keeps every call on it.",
                                "# nightly: -Zsanitizer is unstable."),
            "borrowed": _variant(FUZZ_INSTALL + FUZZ_CACHE, "      # nightly: cargo fuzz needs it\n      - uses: Swatinem/rust-cache@v2\n"
                                 + FUZZ_INSTALL.split("\n", 1)[1] + "      - run: cargo install cargo-fuzz\n"),
        }
        for case, found in cases.items():
            with self.subTest(case=case):
                self.assertTrue(_has(found, "pins nightly without a comment"), found)

    # Round 4: PyYAML reads a flow mapping like a block one, so it is judged, not refused.
    def test_flow_style_env_or_with_is_read_like_block_style(self) -> None:
        found = _add_step("      - env: { RUSTUP_TOOLCHAIN: stable }\n        run: cargo build\n")
        self.assertTrue(_has(found, "names toolchain 'stable'"), found)
        self.assertTrue(_has(found, "py: step 2 reaches cargo on 'stable' before installing it"), found)
        self.assertFalse(_has(found, "flow style"), found)
        found = _add_step("      - uses: PyO3/maturin-action@v1\n        with: { rust-toolchain: stable }\n")
        self.assertTrue(_has(found, "names toolchain 'stable'"), found)
        self.assertFalse(_has(found, "flow style"), found)

    # Round 4, finding 1: YAML forms the hand parser read as empty.
    def test_yaml_forms_the_hand_parser_missed_are_read(self) -> None:
        for form, steps in YAML_FORMS.items():
            with self.subTest(form=form):
                self.assertEqual(["j: step 1 reaches cargo on 'nightly' before installing it"], _channel(steps))

    def test_a_workflow_the_yaml_loader_rejects_is_a_finding(self) -> None:
        found = findings("jobs: [\n", "1.90")
        self.assertTrue(found and found[0].startswith("the workflow is not valid YAML: "), found)

    def test_an_env_that_is_not_a_mapping_is_a_finding(self) -> None:
        text = ONE_JOB + CHECKOUT + INSTALL_STEP + "      - env: ${{ fromJSON(inputs.env) }}\n        run: cargo build\n"
        self.assertEqual(["j: step 2 writes `env` as something other than a mapping, which the guard cannot read"],
                         findings(text, "1.90"))

    # Round 4, finding 2: exec form behind options, and heredocs.
    def test_dockerfile_exec_form_behind_options_and_heredocs_are_refused(self) -> None:
        linked = DOCKER_HEAD + 'COPY --link ["rust-toolchain.toml", "./"]\n'
        self.assertEqual(["line 3 COPY in exec (JSON) form, which the guard cannot read"], dockerfile_findings(linked, "1.90"))
        heredoc = DOCKER_HEAD + "RUN <<EOF\ncargo build\nEOF\n"
        self.assertEqual(["line 3 RUN uses a heredoc, which the guard cannot read"], dockerfile_findings(heredoc, "1.90"))

    # Round 4, finding 3: each fail-closed rule, by its exact message.
    def test_an_unresolvable_working_directory_is_named(self) -> None:
        text = ONE_JOB + CHECKOUT + "      - working-directory: ${{ matrix.dir }}\n        run: cargo build\n"
        self.assertEqual(["j: step 1 reaches cargo where the guard cannot tell which rust-toolchain.toml governs"],
                         findings(text, "1.90"))

    def test_an_exec_form_copy_is_named(self) -> None:
        text = DOCKER_HEAD + 'COPY ["rust-toolchain.toml", "./"]\n'
        self.assertEqual(["line 3 COPY in exec (JSON) form, which the guard cannot read"], dockerfile_findings(text, "1.90"))

    def test_an_exec_form_run_is_named(self) -> None:
        text = DOCKER_HEAD + 'RUN ["cargo", "build"]\n'
        self.assertEqual(["line 3 RUN in exec (JSON) form, which the guard cannot read"], dockerfile_findings(text, "1.90"))

    # Round 4, finding 4: what a job runs comes from its `run:` values and flags, never its keys or names.
    def test_a_nightly_reason_is_read_against_run_values_only(self) -> None:
        for case, (text, expected) in NEEDS_CASES.items():
            with self.subTest(case=case):
                self.assertEqual(expected, findings(text, "1.90"))

    # Round 4, finding 5: `cd` and `pushd`, tokenized, in workflows and in Dockerfiles.
    def test_every_cd_form_moves_the_call(self) -> None:
        reach = "j: step 2 reaches cargo where the guard cannot tell which rust-toolchain.toml governs"
        for form, (snippet, before) in CD_FORMS.items():
            with self.subTest(form=form):
                self.assertEqual(before + [reach], findings(ONE_JOB + CHECKOUT + INSTALL_STEP + snippet, "1.90"))
        docker = DOCKERFILE_FROM_THE_FILE.replace("RUN cargo build --release", 'RUN cd "/opt" && cargo build --release')
        self.assertEqual(["line 7 builds the repository with the base image's toolchain, not rust-toolchain.toml's"],
                         dockerfile_findings(docker, "1.90"))

    # Round 4, finding 6: FROM through ARG is resolved, or refused.
    def test_a_from_behind_an_arg_is_resolved_or_refused(self) -> None:
        by_version = "line 2 names a Rust image by version (rust:1.89); rust-toolchain.toml owns the version"
        self.assertEqual([by_version], dockerfile_findings("ARG TAG=1.89\nFROM rust:${TAG} AS builder\n", "1.90"))
        self.assertEqual([by_version], dockerfile_findings("ARG BASE=rust:1.89\nFROM ${BASE} AS builder\n", "1.90"))
        self.assertEqual(["line 1 FROM the guard cannot resolve: 'rust:${TAG}'"],
                         dockerfile_findings("FROM rust:${TAG} AS builder\n", "1.90"))

    # Round 4: a checkout of another repository carries its toolchain file, not this one's.
    def test_a_foreign_checkout_does_not_carry_this_toolchain_file(self) -> None:
        text = (ONE_JOB + "      - uses: actions/checkout@v7\n        with:\n          repository: someone/other-repo\n"
                + INSTALL_STEP + "      - run: cargo build\n")
        self.assertEqual(["j: step 1 installs in a checkout of someone/other-repo, not from this repository's rust-toolchain.toml",
                          "j: step 2 reaches cargo in a checkout of someone/other-repo, not of this repository"],
                         findings(text, "1.90"))

    def test_a_dockerfile_copy_counts_only_where_the_build_runs(self) -> None:
        cases = {
            "copied elsewhere": DOCKERFILE_FROM_THE_FILE.replace("COPY rust-toolchain.toml ./\n", "COPY rust-toolchain.toml /opt/\n"),
            "built elsewhere": DOCKERFILE_FROM_THE_FILE.replace("COPY Cargo.toml Cargo.lock ./\n", "WORKDIR /build\nCOPY Cargo.toml Cargo.lock ./\n"),
            "exec form": DOCKERFILE_FROM_THE_FILE.replace("COPY rust-toolchain.toml ./\n", 'COPY ["rust-toolchain.toml", "./"]\n'),
        }
        for case, text in cases.items():
            with self.subTest(case=case):
                found = dockerfile_findings(text, "1.90")
                self.assertTrue(found, f"{case}: no finding")

    # Round 3, finding 7: a Rust image named by version is a toolchain name outside the file.
    def test_a_rust_image_named_by_version_is_refused(self) -> None:
        for base in ("rust:1.98-bookworm", "rust:1-slim", "docker.io/library/rust:1.86"):
            with self.subTest(base=base):
                found = dockerfile_findings(DOCKERFILE_FROM_THE_FILE.replace("rust:bookworm", base), "1.90")
                self.assertTrue(_has(found, "names a Rust image by version"), found)
