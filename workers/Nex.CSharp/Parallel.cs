using Nex.Worker;

namespace Nex.CSharp;

/// <summary>Threads of a pool have small stacks, but deeply nested code needs a large one.</summary>
internal static class Parallel
{
    public static void Run(int count, Action<int> work)
    {
        var next = -1;
        Exception? failure = null;
        var threads = Enumerable.Range(0, Math.Min(Environment.ProcessorCount, Math.Max(count, 1))).Select(_ =>
        {
            var thread = new Thread(() =>
            {
                try
                {
                    for (int i; failure is null && (i = Interlocked.Increment(ref next)) < count;)
                        work(i);
                }
                catch (Exception error)
                {
                    failure = error;
                }
            }, Host.StackBytes);
            thread.Start();
            return thread;
        }).ToList();
        threads.ForEach(t => t.Join());
        if (failure is not null)
            throw new InvalidOperationException("a file could not be processed", failure);
    }
}
