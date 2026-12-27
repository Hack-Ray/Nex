namespace Nex.Worker;

/// <summary>
/// The libraries of this worker and of .NET. They are loaded when they are first needed, and
/// an update of nex or its removal can take them away until then. That is no defect of the
/// file that needed one: without it the result of the whole scan is wrong.
/// </summary>
internal static class OwnFiles
{
    /// <summary>
    /// Whether a library could not be loaded or does not fit. Code that opens files of the user
    /// must handle these errors itself, because the types are the same.
    /// </summary>
    public static bool IsFailure(Exception? error) => error switch
    {
        null => false,
        AggregateException all => all.InnerExceptions.Any(IsFailure),
        // Without a name it is about a library that somebody else built and Roslyn reads.
        BadImageFormatException { FileName: null } => false,
        FileNotFoundException or FileLoadException or BadImageFormatException
            or TypeInitializationException or TypeLoadException or MissingMemberException => true,
        _ => IsFailure(error.InnerException),
    };

    /// <summary>
    /// Fails when a library is gone, whether or not somebody noticed. Nothing ever comes back,
    /// so at the end this covers the whole run.
    /// </summary>
    public static void Check()
    {
        var all = (string?)AppContext.GetData("TRUSTED_PLATFORM_ASSEMBLIES") ?? "";
        foreach (var path in all.Split(Path.PathSeparator, StringSplitOptions.RemoveEmptyEntries))
        {
            if (!File.Exists(path))
                throw new InvalidOperationException($"{Path.GetFileName(path)} is gone, so the results are not complete");
        }
    }
}
