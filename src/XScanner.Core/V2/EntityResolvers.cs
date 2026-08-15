namespace XScanner.Core.V2;

public abstract class EntityResolverBase(EntityType supportedType, ResolutionEngine? engine = null) : IEntityResolver
{
    private readonly ResolutionEngine _engine = engine ?? new ResolutionEngine();

    public QueryResolution Resolve(QueryRequest request, IEnumerable<EntityIdentity> entities)
    {
        ArgumentNullException.ThrowIfNull(request);
        if (request.EntityType != supportedType)
            throw new ArgumentException($"{GetType().Name} only supports {supportedType} queries.", nameof(request));
        return _engine.Resolve(request, entities);
    }
}

public sealed class TableResolver(ResolutionEngine? engine = null)
    : EntityResolverBase(EntityType.Table, engine);

public sealed class StoredProcedureResolver(ResolutionEngine? engine = null)
    : EntityResolverBase(EntityType.StoredProcedure, engine);

public sealed class CSharpResolver(ResolutionEngine? engine = null)
    : EntityResolverBase(EntityType.CSharp, engine);
