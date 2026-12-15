#!/usr/bin/env python3
"""Compare WAL buffers on a disposable local PostgreSQL, using SheetForge's real import."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
TEST = "database::performance_matrix::run_stage"
STATS = """
SELECT json_build_object('wal_bytes', wal_bytes, 'buffers_full', wal_buffers_full,
                         'writes', wal_write, 'write_ms', wal_write_time,
                         'sync_ms', wal_sync_time)
FROM pg_stat_wal
"""


def build():
    output = subprocess.check_output(
        ["cargo", "test", "--release", "--locked", "--no-run", "--message-format=json"],
        cwd=ROOT / "src-tauri", text=True)
    return next(record["executable"] for record in map(json.loads, output.splitlines())
                if record.get("executable") and record["profile"]["test"])


def run(folder, args, binary):
    case = dict(name="wal", kind="xlsx", files=args.files, rows=args.rows, cols=100)
    cases = folder / "cases.json"
    cases.write_text(json.dumps([dict(case, files=1) if args.repeat_source else case]))
    env = {k: v for k, v in os.environ.items() if not k.startswith(("PG", "SF_"))}
    env.update(SF_REVIEW_DIR=str(folder), SF_CASE="wal")

    def stage(name):
        output = subprocess.check_output(
            [binary, "--ignored", "--exact", TEST, "--nocapture"],
            env=dict(env, SF_STAGE=name), text=True, encoding="utf-8")
        return dict(line.split(" ", 1) for line in output.splitlines()
                    if line.startswith(("SCAN_MS ", "NATIVE_SHEETS ", "RESULT ")))

    stage("generate")
    if args.repeat_source:
        sources = folder / "fixtures/wal/sources"
        for i in range(1, args.files):
            (sources / f"input{i:03}.xlsx").hardlink_to(sources / "input000.xlsx")
        cases.write_text(json.dumps([case]))

    data = folder / "pg"
    pw = folder / "password"
    pw.write_text(secrets.token_hex(24))
    subprocess.run(["initdb", "-D", data, "-U", "postgres", "-E", "UTF8", "--locale=C",
                    "--auth=scram-sha-256", "--pwfile", pw], env=env, check=True,
                   stdout=subprocess.DEVNULL)
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = str(sock.getsockname()[1])
    env.update(SF_PG_PORT=port, SF_PG_PASSWORD=pw.read_text())
    pw.unlink()
    db_env = dict(env, PGHOST="127.0.0.1", PGPORT=port, PGDATABASE="postgres", PGUSER="postgres",
                  PGPASSWORD=env["SF_PG_PASSWORD"], PGOPTIONS="-c synchronize_seqscans=off")
    psql = ["psql", "-qXAt", "-v", "ON_ERROR_STOP=1", "-c"]

    def sql(query):
        return subprocess.check_output(psql + [query], env=db_env, text=True).strip()

    def control(*cmd):
        subprocess.run(["pg_ctl", "-D", data, "-w", *cmd], check=True,
                       env=env, stdout=subprocess.DEVNULL)

    reference = None
    for rep in range(args.runs):
        for mb in args.buffers_mb[::1 if rep % 2 == 0 else -1]:
            options = (f"-h 127.0.0.1 -p {port} -c unix_socket_directories= "
                       f"-c track_wal_io_timing=on -c wal_buffers={mb}MB")
            control("-l", folder / "pg.log", "-o", options, "start")
            try:
                if not data.samefile(sql("SHOW data_directory")):
                    raise RuntimeError("Unexpected PostgreSQL data directory")
                before = json.loads(sql(STATS))
                log = stage("pg_binary_pipeline")
                after = json.loads(sql(STATS))
                result = json.loads(log["RESULT"])
                with subprocess.Popen(psql + ["COPY public.sf_performance TO STDOUT (FORMAT binary)"],
                                      stdout=subprocess.PIPE, env=db_env) as process:
                    digest = hashlib.file_digest(process.stdout, "sha256").hexdigest()
                    if process.wait():
                        raise RuntimeError("Binary COPY verification failed")
                if reference is not None and digest != reference:
                    raise RuntimeError("Row order or values changed")
                reference = digest
                scan = float(log["SCAN_MS"])
                print(json.dumps(dict(run=rep + 1, wal_buffers=sql("SHOW wal_buffers"),
                                      sync_method=sql("SHOW wal_sync_method"),
                                      native_sheets=log["NATIVE_SHEETS"], rows=result["data"]["rows"],
                                      scan_ms=scan, import_ms=result["ms"], total_ms=scan + result["ms"],
                                      sha256=digest, **{k: after[k]-before[k] for k in before})), flush=True)
            finally:
                control("-m", "fast", "stop")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--files", type=int, default=12)
    parser.add_argument("--rows", type=int, default=100000)
    parser.add_argument("--runs", type=int, default=1)
    parser.add_argument("--buffers-mb", type=int, nargs="+", default=[4, 64])
    parser.add_argument("--repeat-source", action="store_true",
                        help="Reuse the first workbook under separate file names")
    args = parser.parse_args()
    if min(args.files, args.rows, args.runs, *args.buffers_mb) < 1 or args.rows > 1048575:
        parser.error("Use positive sizes and at most 1048575 data rows per workbook")
    binary = build()
    with tempfile.TemporaryDirectory(prefix="sheetforge-wal-") as tmp:
        run(Path(tmp).resolve(), args, binary)


if __name__ == "__main__":
    main()
