using System.Text.Json;
using System.Text.Json.Serialization;

namespace Nex.SqlServer;

/// <summary>
/// One line of input. The protocol is described in crates/nex-analyzers/src/worker.rs.
/// Only the fields of the given <c>type</c> are set.
/// </summary>
internal sealed record Request(
    string Type,
    int? Protocol,
    int? Count,
    int? Id,
    string? Language,
    string? DatabaseKind,
    string? File,
    string? Parameters,
    string? Text);

internal sealed record Served(string Language, string DatabaseKind);

internal sealed record Hello(string Type, int Protocol, IReadOnlyList<Served> Analyzers);

internal sealed record End(string Type, int Count);

internal sealed record Result(
    string Type,
    int Id,
    string Language,
    string DatabaseKind,
    IReadOnlyList<Definition> Definitions,
    IReadOnlyList<Reference> References,
    IReadOnlyList<Finding> Findings,
    IReadOnlyList<object> Fragments);

internal sealed record Definition(
    int? From, string Kind, string? Database, string? Schema, string Name, int Line, bool Partial);

internal sealed record Reference(
    bool Uncertain,
    int? From,
    string Kind,
    IReadOnlyList<string> Targets,
    string? Database,
    IReadOnlyList<string> Schemas,
    string Name,
    int Line);

internal sealed record Finding(int? From, string Code, string Detail, int Line);

internal static class Json
{
    public static readonly JsonSerializerOptions Options = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower,
        UnmappedMemberHandling = JsonUnmappedMemberHandling.Disallow,
    };
}
