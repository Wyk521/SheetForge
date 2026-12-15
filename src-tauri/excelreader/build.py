"""Build the in-process XLSX adapter from the pinned ExcelReader Core sources."""
import hashlib
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile

HERE = Path(__file__).resolve().parent
REVISION = "169179fc306f18b1f1fece09734022d4eeb1d73b"  # v7.5.4
SHA256 = "7cee84e5e883dcbfd3e5b9927c0bdab52f90924e9117f097b72d77d8940558ff"


def patch(core, file, old, new):
    source = core / file
    text = source.read_text(encoding="utf-8")
    if text.count(old) != 1:
        raise ValueError(f"Unexpected ExcelReader source in {file}")
    source.write_text(text.replace(old, new), encoding="utf-8")


def prepare(core, archive):
    if not archive.exists():
        url = f"https://codeload.github.com/GabrielMarquezMatte/ExcelReader/tar.gz/{REVISION}"
        subprocess.run(["curl", "-fsSL", "--retry", "3", url, "-o", str(archive)], check=True)
    if hashlib.sha256(archive.read_bytes()).hexdigest() != SHA256:
        archive.unlink()
        raise ValueError("ExcelReader archive hash mismatch")
    with tarfile.open(archive) as tar:
        prefix = f"ExcelReader-{REVISION}/src/ExcelReader.Core/"
        for item in tar:
            if item.isfile() and item.name.startswith(prefix) and item.name.endswith(".cs"):
                target = core / item.name[len(prefix):]
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(tar.extractfile(item).read())

    # This private build only writes SheetForge output. Keep the first row frozen.
    patch(core, "Writer/Xlsx/XlsxSheetWriter.cs", "{BuildSheetViewsXml()}",
          r'<sheetViews><sheetView workbookViewId=\"0\"><pane ySplit=\"1\" topLeftCell=\"A2\" '
          r'activePane=\"bottomLeft\" state=\"frozen\"/></sheetView></sheetViews>')
    # A million rows x 100 columns can exceed 4 GiB of XML. Only raise the
    # limit on the streaming worksheet cursor, never on materialized ZIP parts.
    patch(core, "Reader/Xlsx/XlsxWorkbook.cs",
          "_zip.OpenEntryStream(entry, _decompressedBytes.ForRead(), _options)",
          "_zip.OpenEntryStream(entry, new DecompressedByteCounter(8L << 30), _options)")
    # Keep Calamine's duration and ISO-text semantics for the whole workbook.
    patch(core, "Reader/Xlsx/XlsxWorkbook.Enumerator.cs", "=> Kind.IsoDate,",
          "=> throw new NotSupportedException(),")
    patch(core, "Reader/Xlsx/XlsxWorkbook.Styles.cs", "custom[id] = NumberFormat.LooksLikeDate",
          "custom[id] = global::Bridge.DateFormat")
    patch(core, "Reader/Xlsx/XlsxWorkbook.Styles.cs", "flags.Add(WorkbookLookups.ResolveDateFlag",
          "if (numFmtId is 46 or (>= 71 and <= 81)) throw new NotSupportedException(); "
          "flags.Add(WorkbookLookups.ResolveDateFlag")


def main(rid, output):
    output = Path(output).resolve()
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        project = Path(tmp)
        (project / "global.json").write_text(
            '{"sdk":{"version":"11.0.100","rollForward":"latestFeature"}}', encoding="utf-8")
        prepare(project / "Core", output / "excelreader.tar.gz")
        for name in ("Bridge.cs", "SheetForgeExcel.csproj"):
            shutil.copyfile(HERE / name, project / name)
        subprocess.run(["dotnet", "publish", "-c", "Release", "-r", rid,
                        "-p:IlcSingleThreaded=true", "-p:UseLdClassicXCodeLinker=false",
                        "-o", "publish"], cwd=project, check=True)
        ext = {"win": "dll", "linux": "so", "osx": "dylib"}[rid.split("-")[0]]
        library = project / "publish" / f"SheetForgeExcel.{ext}"
        shutil.copyfile(library, output / "runtime.bin")
        sdk = subprocess.check_output(["dotnet", "--list-sdks"], text=True).strip().splitlines()
        selected = next(s for s in reversed(sdk) if s.startswith("11."))
        sdk_root = Path(selected.split("[", 1)[1].rstrip("]")).parent
        notices = [HERE / "LICENSE", HERE / "THIRD-PARTY-NOTICES.md",
                   sdk_root / "LICENSE.txt", sdk_root / "ThirdPartyNotices.txt"]
        (output / "NOTICE.txt").write_bytes(b"\n\n".join(p.read_bytes() for p in notices))


if __name__ == "__main__":
    main(*sys.argv[1:])
