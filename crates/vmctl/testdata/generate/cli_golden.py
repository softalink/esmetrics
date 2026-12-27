#!/usr/bin/env python3
"""Records how the vmctl of Go reacts to the command lines in ../cli/cases.txt.

  cli_golden.py <vmctl binary>     writes ../cli/golden.json

The help texts of the commands are stored once: `{{influx}}` stands for one, and `{{influx+commands}}` for the variant with
the COMMANDS section, which is shown after a wrong usage.
"""
import json, os, re, shlex, subprocess, sys, tempfile

DIR = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../cli")
COMMANDS = "\n\nCOMMANDS:\n   help, h  Shows a list of commands or help for one command"
ENV = {"PATH": "/usr/bin:/bin", "HOME": "/", "TMPDIR": "/tmp", "TZ": "UTC"}


def run(args, cwd):
    p = subprocess.run([sys.argv[1], *args], env=ENV, cwd=cwd, stdin=subprocess.DEVNULL, capture_output=True,
                       text=True, start_new_session=True)
    return p.returncode, p.stdout, p.stderr


def normalize(s):
    """Removes what differs between two runs, and uses the texts of Rust for the errors of the OS."""
    s = re.sub(r"^\d{4}/\d\d/\d\d \d\d:\d\d:\d\d ", "<time> ", s, flags=re.M)
    s = re.sub(r"Total time: .*", "Total time: <duration>", s)
    s = re.sub(r"at TS \d+", "at TS <now>", s)
    s = re.sub(r"^.*\t(build version|command-line flags).*\n", "", s, flags=re.M)
    s = re.sub(r"vmctl version .*", "vmctl version <version>", s)
    s = re.sub(r"\n\nVERSION:\n.*", "", s)
    s = s.replace("\n   --version, -v  print the version", "").replace("--help, -h     show", "--help, -h  show")
    s = s.replace("connect: connection refused", "Connection refused (os error 111)")
    return s.replace("no such file or directory", "No such file or directory (os error 2)")


def main():
    with tempfile.TemporaryDirectory() as cwd:
        names = re.findall(r"^   ([\w-]+)  ", run([], cwd)[1].split("COMMANDS:")[1], re.M)
        texts = {name: normalize(run([name, "--help"], cwd)[1]) for name in names}
        texts["app"] = normalize(run([], cwd)[1])
        cases = []
        for line in open(f"{DIR}/cases.txt").read().splitlines():
            code, out, err = run(shlex.split(line), cwd)
            out = normalize(out)
            for name, text in texts.items():
                out = out.replace(text, "{{%s}}" % name)
                out = out.replace(text.replace(" [command options]", " [command options]" + COMMANDS, 1),
                                  "{{%s+commands}}" % name)
            cases.append({"args": shlex.split(line), "code": code, "out": out, "err": normalize(err)})
    with open(f"{DIR}/golden.json", "w") as f:
        json.dump({"texts": texts, "cases": cases}, f, indent=1, ensure_ascii=False)
        f.write("\n")


main()
