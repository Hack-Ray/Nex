using Nex.SqlServer;
using Nex.Worker;

return Host.Run(
    "nex-sql-worker",
    new Served(TSqlAnalyzer.Language, TSqlAnalyzer.DatabaseKind),
    (files, _, send) => Jobs.Run(files, file => send(TSqlAnalyzer.Analyze(file.Id!.Value, file.Text!, file.Parameters ?? "", file.Database))));
