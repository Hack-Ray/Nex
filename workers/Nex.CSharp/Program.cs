using Nex.CSharp;
using Nex.Worker;

return Host.Run(
    "nex-csharp-worker",
    new Served(CSharpAnalyzer.Language, ""),
    (files, sqlCalls, send) =>
    {
        foreach (var result in CSharpAnalyzer.Analyze(files.ToList(), sqlCalls))
            send(result);
    });
