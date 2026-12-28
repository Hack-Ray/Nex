using System.Diagnostics;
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
    /// Reads the files one by one, or all of them before the first result. It passes every
    /// result on, from any thread and in any order. The second argument has the declared calls.
    /// </param>
    public static int Run(string name, Served analyzer, Action<IEnumerable<Request>, IReadOnlyList<SqlCall>, Action<Result>> analyze)
    {
        var exitCode = 1;
        var thread = new Thread(() =>
        {
            try
            {
                Talk(analyzer, analyze);
                Timing.Report(name);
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

    /// <summary>
    /// A closed input does not show that nex is gone, because nex closes it as soon as it has
    /// sent all files. The analysis can take minutes after that.
    /// </summary>
    private static void StopWith(int nex)
    {
        void Wait()
        {
            try
            {
                using var process = Process.GetProcessById(nex);
                process.WaitForExit();
            }
            catch (ArgumentException)
            {
                // It is gone already.
            }
        }
        var thread = new Thread(() =>
        {
            try
            {
                Wait();
            }
            catch (Exception)
            {
                // Not allowed to watch it. The next result that nobody reads ends this process.
                return;
            }
            Environment.Exit(1);
        }) { IsBackground = true };
        thread.Start();
    }

    private static void Talk(Served analyzer, Action<IEnumerable<Request>, IReadOnlyList<SqlCall>, Action<Result>> analyze)
    {
        // Not the console encodings: Windows would use a code page, or add a BOM.
        var utf8 = new UTF8Encoding(encoderShouldEmitUTF8Identifier: false, throwOnInvalidBytes: true);
        using var input = new StreamReader(Console.OpenStandardInput(), utf8);
        using var output = new StreamWriter(Console.OpenStandardOutput(), utf8) { NewLine = "\n" };

        void Send<T>(T message) => Timing.Send(() =>
        {
            var line = JsonSerializer.Serialize(message, Json.Options);
            lock (output)
            {
                output.WriteLine(line);
                output.Flush();
            }
            return true;
        });

        Request Next() => Timing.Receive(() =>
        {
            var line = input.ReadLine() ?? throw new InvalidDataException("the input ended early");
            return JsonSerializer.Deserialize<Request>(line, Json.Options)
                ?? throw new InvalidDataException("the input contains null");
        });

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
        Jobs.Limit = Math.Max(hello.Jobs ?? 1, 1);
        if (hello.Process is { } nex)
            StopWith(nex);
        var sent = 0;
        analyze(Files(), hello.SqlCalls ?? [], result =>
        {
            Send(result);
            Interlocked.Increment(ref sent);
        });
        // nex publishes nothing without this last message.
        OwnFiles.Check();
        Send(new End("end", sent));
    }
}
