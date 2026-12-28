using System.Text.Json;
using System.Text.Json.Serialization;

namespace Nex.Worker;

/// <summary>
/// One line of input. The protocol is described in crates/nex-analyzers/src/worker.rs.
/// Only the fields of the given <c>type</c> are set.
/// </summary>
internal sealed record Request(
    string Type,
    int? Protocol,
    int? Jobs,
    int? Process,
    int? Count,
    int? Id,
    string? Language,
    string? DatabaseKind,
    string? Database,
    string? Source,
    string? Path,
    string? File,
    string? Parameters,
    string? Text,
    IReadOnlyList<SqlCall>? SqlCalls);

/// <summary>Methods that the settings declare to run the SQL in one argument.</summary>
internal sealed record SqlCall(string Type, IReadOnlyList<string> Methods, int SqlArgument);

internal sealed record Served(string Language, string DatabaseKind);

internal sealed record Hello(string Type, int Protocol, string Version, IReadOnlyList<Served> Analyzers);

internal sealed record End(string Type, int Count);

internal sealed record Result(
    string Type,
    int Id,
    string Language,
    string DatabaseKind,
    IReadOnlyList<Definition> Definitions,
    IReadOnlyList<Reference> References,
    IReadOnlyList<Finding> Findings,
    IReadOnlyList<Fragment> Fragments)
{
    /// <summary>Hash of the code outside of all definitions, made by <see cref="Tokens"/>.</summary>
    public string? Surroundings { get; init; }
}

internal sealed record Definition(
    int? From, string Kind, string? Database, string? Schema, string Name, int Line, bool Partial)
{
    public string? Package { get; init; }

    /// <summary>Hash of the definition with its body. Null stands for the whole file.</summary>
    public string? Content { get; init; }
}

internal sealed record Reference(
    bool Uncertain,
    int? From,
    string Kind,
    IReadOnlyList<string> Targets,
    string? Database,
    IReadOnlyList<string> Schemas,
    string Name,
    int Line)
{
    public string? Package { get; init; }
    public string? Source { get; init; }
    public bool Incoming { get; init; }
    public string? File { get; init; }
}

internal sealed record Finding(int? From, string Code, string Detail, int Line);

internal sealed record Fragment(
    int? From, string Text, string? DatabaseKind, string Parameters, IReadOnlyList<int> Lines);

internal static class Json
{
    public static readonly JsonSerializerOptions Options = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower,
        UnmappedMemberHandling = JsonUnmappedMemberHandling.Disallow,
    };
}
