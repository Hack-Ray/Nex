using System.Reflection;
using System.Text;
using System.Text.Json;

namespace Nex.Worker;

/// <summary>Speaks the protocol with nex on stdin and stdout.</summary>
internal static class Host
{
    private const int Protocol = 2;

    /// <summary>The version of nex that this worker belongs to, from Cargo.toml.</summary>
    private static readonly string Version = typeof(Host).Assembly
        .GetCustomAttribute<AssemblyInformationalVersionAttribute>()!.InformationalVersion;

    /// <summary>Parsers are recursive, so long expressions need far more than 1 MiB.</summary>
    public const int StackBytes = 256 * 1024 * 1024;

    /// <param name="analyze">
    /// Reads the files one by one, or all of them before the first result.
    /// </param>
    public static int Run(string name, Served analyzer, Func<IEnumerable<Request>, IEnumerable<Result>> analyze)
    {
        var exitCode = 1;
        var thread = new Thread(() =>
        {
            try
            {
                Talk(analyzer, analyze);
                exitCode = 0;
            }
            catch (Exception error)
            {
                Console.Error.WriteLine(OwnFiles.IsFailure(error)
                    ? $"{name}: a library that belongs to nex cannot be loaded; if this stays, install nex again\n{error.GetBaseException().Message}"
                    : $"{name}: {error.Message}");
            }
        }, StackBytes);
        thread.Start();
        thread.Join();
        return exitCode;
    }

    private static void Talk(Served analyzer, Func<IEnumerable<Request>, IEnumerable<Result>> analyze)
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

        var received = 0;
        IEnumerable<Request> Files()
        {
            while (true)
            {
                var request = Next();
                if (request.Type == "end")
                {
                    if (request.Count != received)
                        throw new InvalidDataException("the number of files does not match");
                    yield break;
                }
                if (request is not { Type: "analyze", Id: not null, Text: not null, File: not null }
                    || request.Language != analyzer.Language
                    || request.DatabaseKind != analyzer.DatabaseKind)
                    throw new InvalidDataException("the request is not supported");
                received++;
                yield return request;
            }
        }

        var hello = Next();
        // Answer even another version, so that nex can tell the user what to install.
        Send(new Hello("hello", Protocol, Version, [analyzer]));
        if (hello.Type != "hello" || hello.Protocol != Protocol)
            throw new InvalidDataException($"this worker needs protocol {Protocol}");
        var sent = 0;
        foreach (var result in analyze(Files()))
        {
            Send(result);
            sent++;
        }
        // nex publishes nothing without this last message.
        OwnFiles.Check();
        Send(new End("end", sent));
    }
}
