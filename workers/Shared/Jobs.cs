using System.Runtime.ExceptionServices;

namespace Nex.Worker;

/// <summary>The only place that analyzes several files at the same time.</summary>
internal static class Jobs
{
    /// <summary>The number that nex allows for the whole scan.</summary>
    public static int Limit { get; set; } = 1;

    /// <summary>The most threads that worked at the same time, for <see cref="Timing"/>.</summary>
    public static int Threads { get; private set; }

    /// <summary>
    /// Takes one item at a time, so a long input is never held as a whole. After a failure no
    /// thread starts another item. Threads of a pool have small stacks, but deeply nested code
    /// needs a large one.
    /// </summary>
    public static void Run<T>(IEnumerable<T> items, Action<T> work)
    {
        using var source = items.GetEnumerator();
        Exception? failure = null;
        void Work()
        {
            try
            {
                while (true)
                {
                    T item;
                    lock (source)
                    {
                        if (failure is not null || !source.MoveNext())
                            return;
                        item = source.Current;
                    }
                    try
                    {
                        work(item);
                    }
                    catch (Exception error)
                    {
                        throw new InvalidOperationException("a file could not be processed", error);
                    }
                }
            }
            catch (Exception error)
            {
                Interlocked.CompareExchange(ref failure, error, null);
            }
        }
        var count = items.TryGetNonEnumeratedCount(out var known) ? Math.Clamp(known, 1, Limit) : Limit;
        Threads = Math.Max(Threads, count);
        var threads = Enumerable.Range(0, count).Select(_ => new Thread(Work, Host.StackBytes)).ToList();
        threads.ForEach(t => t.Start());
        threads.ForEach(t => t.Join());
        if (failure is not null)
            ExceptionDispatchInfo.Throw(failure);
    }
}
