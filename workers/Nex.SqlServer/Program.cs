using System.Text;
using System.Text.Json;

namespace Nex.SqlServer;

internal static class Program
{
    private const int Protocol = 1;

    /// <summary>The parser is recursive, so long expressions need far more than 1 MiB.</summary>
    private const int StackBytes = 256 * 1024 * 1024;

    private static int Main()
    {
        var exitCode = 1;
        var thread = new Thread(() => exitCode = Guard(), StackBytes);
        thread.Start();
        thread.Join();
        return exitCode;
    }

    private static int Guard()
    {
        try
        {
            Run();
            return 0;
        }
        catch (Exception error)
        {
            Console.Error.WriteLine($"nex-sql-worker: {error.Message}");
            return 1;
        }
    }

    private static void Run()
    {
        // Not the console encodings: Windows would use a code page, or add a BOM.
        var utf8 = new UTF8Encoding(encoderShouldEmitUTF8Identifier: false, throwOnInvalidBytes: true);
        using var input = new StreamReader(Console.OpenStandardInput(), utf8);
        using var output = new StreamWriter(Console.OpenStandardOutput(), utf8) { NewLine = "\n" };

        void Send<T>(T message)
        {
            output.WriteLine(JsonSerializer.Serialize(message, Json.Options));
            output.Flush();
        }

        Request Next()
        {
            var line = input.ReadLine() ?? throw new InvalidDataException("the input ended early");
            return JsonSerializer.Deserialize<Request>(line, Json.Options)
                ?? throw new InvalidDataException("the input contains null");
        }

        var hello = Next();
        // Answer even another version, so that nex can tell the user what to install.
        Send(new Hello("hello", Protocol, [new Served(TSqlAnalyzer.Language, TSqlAnalyzer.DatabaseKind)]));
        if (hello.Type != "hello" || hello.Protocol != Protocol)
            throw new InvalidDataException($"this worker needs protocol {Protocol}");

        var count = 0;
        while (true)
        {
            var request = Next();
            if (request.Type == "end")
            {
                if (request.Count != count)
                    throw new InvalidDataException("the number of files does not match");
                break;
            }
            if (request is not { Type: "analyze", Id: { } id, Text: { } text }
                || request.Language != TSqlAnalyzer.Language
                || request.DatabaseKind != TSqlAnalyzer.DatabaseKind)
                throw new InvalidDataException("the request is not supported");
            Send(TSqlAnalyzer.Analyze(id, text, request.Parameters ?? ""));
            count++;
        }
        Send(new End("end", count));
    }
}
