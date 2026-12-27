using System.Diagnostics;
using System.Text.Json;

namespace Nex.Worker;

/// <summary>
/// What this process cost, for scripts/nex/measure.py. Nothing is written unless NEX_TIMING
/// is set, and nothing of it reaches a result.
/// </summary>
internal static class Timing
{
    private static readonly bool IsOn = !string.IsNullOrEmpty(Environment.GetEnvironmentVariable("NEX_TIMING"));

    private static long _receive, _send;

    /// <summary>Waiting for lines of nex and reading them as JSON.</summary>
    public static T Receive<T>(Func<T> work) => Measure(work, ref _receive);

    /// <summary>Writing results as JSON and waiting until nex takes them.</summary>
    public static T Send<T>(Func<T> work) => Measure(work, ref _send);

    private static T Measure<T>(Func<T> work, ref long total)
    {
        if (!IsOn)
            return work();
        var start = Stopwatch.GetTimestamp();
        var result = work();
        Interlocked.Add(ref total, Stopwatch.GetTimestamp() - start);
        return result;
    }

    public static void Report(string name)
    {
        if (!IsOn)
            return;
        using var process = Process.GetCurrentProcess();
        Console.Error.WriteLine(JsonSerializer.Serialize(new
        {
            timing = name,
            jobs = Jobs.Limit,
            threads = Jobs.Threads,
            cpu_ms = process.TotalProcessorTime.TotalMilliseconds,
            peak_bytes = process.PeakWorkingSet64,
            receive_ms = _receive * 1000.0 / Stopwatch.Frequency,
            send_ms = _send * 1000.0 / Stopwatch.Frequency,
        }));
    }
}
