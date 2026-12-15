// ExcelReader 7.5.4. Unlike the generic row ABI, keep worksheet coordinates and
// never infer a type from a sample. All buffers are borrowed for one call only.
global using ReadOnlyMemoryStream = ExcelReader.Core.Reader.Internal.ReadOnlyMemoryStream;
using System.Runtime.InteropServices;
using System.Text;
using ExcelReader.Core.Reader;
using ExcelReader.Core.Reader.Internal;
using ExcelReader.Core.Reader.Xlsx;
using ExcelReader.Core.Writer;
using ExcelReader.Core.Writer.Xlsx;

internal static unsafe class Bridge
{
    [StructLayout(LayoutKind.Sequential)]
    internal struct Cell
    {
        public int Column, Kind;
        public double Number;
        public byte* Text;
        public int Length;
    }

    private static T Get<T>(nint h) => (T)GCHandle.FromIntPtr(h).Target!;
    private static nint Keep(object value) => GCHandle.ToIntPtr(GCHandle.Alloc(value));

    // Ordinary currency, locale and colour tags may occur in every sheet.
    // Only hand off ambiguous date masks and elapsed time to Calamine.
    internal static bool DateFormat(string code)
    {
        foreach (var tag in new[] { "[h]", "[hh]", "[m]", "[mm]", "[s]", "[ss]", "A/P" })
            if (code.Contains(tag, StringComparison.OrdinalIgnoreCase))
                throw new NotSupportedException();
        bool date = NumberFormat.LooksLikeDate(code);
        if (date && code.AsSpan().IndexOfAny(';', '_', '*') >= 0)
            throw new NotSupportedException();
        return date;
    }

    [UnmanagedCallersOnly(EntryPoint = "sf_open")]
    public static nint Open(byte* path, int len)
    {
        try
        {
            var file = Encoding.UTF8.GetString(path, len);
            var options = new ExcelReaderOptions { MaxTotalDecompressedBytes = 1024L * 1024 * 1024 };
            return Keep(Excel.FromXlsxFile(file, options));
        }
        catch { return 0; }
    }

    [UnmanagedCallersOnly(EntryPoint = "sf_sheet")]
    public static int Sheet(nint handle, int index, byte* name, int capacity)
    {
        try
        {
            var sheets = Get<XlsxWorkbook>(handle).Sheets;
            if (index == sheets.Count) return 0;
            if (sheets[index].Name.Length == 0) return -1;
            return Encoding.UTF8.GetBytes(sheets[index].Name, new Span<byte>(name, capacity));
        }
        catch { return -1; }
    }

    [UnmanagedCallersOnly(EntryPoint = "sf_read")]
    public static int Read(nint handle, int index, void* state,
        delegate* unmanaged<void*, int, int, Cell*, int, int> accept)
    {
        try
        {
            var book = Get<XlsxWorkbook>(handle);
            using var rows = book.Sheets[index].GetEnumerator();
            var indexed = (IRowIndexedEnumerator)rows;
            indexed.EnableRowIndex();
            Cell[] cells = new Cell[128];
            while (rows.MoveNext())
            {
                var row = rows.Current;
                var desc = row.Descriptors;
                if (desc.IsEmpty) continue;
                if (desc.Length > 16384) return -1;
                if (desc.Length > cells.Length) cells = new Cell[desc.Length];
                fixed (byte* shared = row.Shared, values = row.RowValues, buffer = row.RowBuffer)
                fixed (Cell* ptr = cells)
                {
                    for (int i = 0; i < desc.Length; ++i)
                    {
                        ref readonly var src = ref desc[i];
                        var data = src.Source switch {
                            CellValueSource.Shared => shared,
                            CellValueSource.RowBuffer => buffer,
                            _ => values
                        };
                        // Validate the range against its actual backing span before borrowing it.
                        _ = row.ValueOf(in src);
                        cells[i] = new Cell {
                            Column = src.Column, Kind = (int)src.Type,
                            Number = src.HasNumber ? src.Number : double.NaN,
                            Text = data + src.Start, Length = src.Length
                        };
                    }
                    int status = accept(state, indexed.RowIndex, book.IsDate1904 ? 1 : 0, ptr, desc.Length);
                    if (status != 0) return status;
                }
            }
            return 0;
        }
        catch { return -1; }
    }

    private sealed class Output : IDisposable
    {
        public readonly XlsxWorkbookWriter Book;
        public XlsxSheetWriter? Sheet;
        public readonly int Header;
        public readonly int[] Formats;
        private readonly FileStream file;

        public Output(string path)
        {
            file = new FileStream(path, FileMode.Truncate, FileAccess.Write, FileShare.None);
            try
            {
                Book = XlsxWorkbookWriter.Create(file, leaveOpen: true);
                var edge = new CellBorder(ExcelBorderStyle.Thin);
                Header = Book.AddStyle(new CellStyle {
                    Bold = true, FontColor = new ExcelColor(255,255,255),
                    FillColor = new ExcelColor(0x25,0x63,0xEB),
                    HorizontalAlignment = ExcelHorizontalAlignment.Center,
                    Left = edge, Right = edge, Top = edge, Bottom = edge
                });
                Formats = new [] { "yyyy-mm-dd", "yyyy-mm-dd hh:mm:ss", "yyyy-mm-dd hh:mm:ss.000",
                    "hh:mm:ss", "hh:mm:ss.000" }.Select(p => Book.AddStyle(new CellStyle { NumberFormat = p })).ToArray();
            }
            catch { file.Dispose(); throw; }
        }

        public void Dispose()
        {
            try { Sheet?.Dispose(); }
            finally { try { Book.Dispose(); } finally { file.Dispose(); } }
        }
    }

    [UnmanagedCallersOnly(EntryPoint = "sf_create")]
    public static nint Create(byte* path, int len)
    {
        try { return Keep(new Output(Encoding.UTF8.GetString(path, len))); }
        catch { return 0; }
    }

    [UnmanagedCallersOnly(EntryPoint = "sf_emit")]
    public static int Emit(nint handle, int newSheet, Cell* cells, int count)
    {
        try
        {
            var output = Get<Output>(handle);
            if (newSheet > 0)
            {
                output.Sheet?.Dispose();
                output.Sheet = output.Book.AddSheet($"合并结果_{newSheet:000}");
                for (int i = 0; i < count; i++)
                    output.Sheet.SetColumnWidth(i, cells[i].Number);
            }
            using var row = newSheet > 0 ? output.Sheet!.StartRow(output.Header) : output.Sheet!.StartRow();
            for (int i = 0; i < count; ++i)
            {
                ref readonly var c = ref cells[i];
                switch (c.Kind)
                {
                    case 0: row.Skip(); break;
                    case 1: row.WriteUtf8(new ReadOnlySpan<byte>(c.Text, c.Length)); break;
                    case 2: row.Write(c.Number); break;
                    case 4: row.Write(c.Number != 0); break;
                    default: row.Style(output.Formats[c.Kind - 10]).Write(c.Number); break;
                }
            }
            return 0;
        }
        catch { return -1; }
    }

    [UnmanagedCallersOnly(EntryPoint = "sf_close")]
    public static int Close(nint handle)
    {
        try
        {
            var owned = GCHandle.FromIntPtr(handle);
            try { ((IDisposable)owned.Target!).Dispose(); }
            finally { owned.Free(); }
            return 0;
        }
        catch { return -1; }
    }
}
