using Nex.CSharp;
using Nex.Worker;

return Host.Run(
    "nex-csharp-worker",
    new Served(CSharpAnalyzer.Language, ""),
    files => CSharpAnalyzer.Analyze(files.ToList()));
