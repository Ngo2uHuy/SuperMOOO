using SuperMOOO.Core.Publishing;
using static SuperMOOO.Data.Repositories.Publishing.PubSql;

namespace SuperMOOO.Data.Repositories.Publishing;

[Service(As = [typeof(IChannelLessonRepository)])]
public sealed class ChannelLessonRepository(IDbConnectionFactory factory) : IChannelLessonRepository
{
    private const int IdChunk = 500;

    private sealed class PostRow
    {
        public string PublicationId { get; set; } = "";
        public string Title { get; set; } = "";
        public string Description { get; set; } = "";
        public string TagsJson { get; set; } = "[]";
        public string ItemTagsJson { get; set; } = "[]";
        public long? DurationMs { get; set; }
        public long PublishedAt { get; set; }
    }

    private sealed class LessonRow
    {
        public string Id { get; set; } = "";
        public string DestinationId { get; set; } = "";
        public string Text { get; set; } = "";
        public string Evidence { get; set; } = "";
        public string Status { get; set; } = "";
        public int SampleCount { get; set; }
        public long CreatedAt { get; set; }
        public long UpdatedAt { get; set; }
    }

    public async Task<IReadOnlyList<LearningPost>> ListPostsAsync(string destinationId, DateTimeOffset publishedBeforeUtc, CancellationToken ct)
    {
        await using var db = await factory.OpenAsync().ConfigureAwait(false);
        var rows = await db.QueryAsync<PostRow>(new CommandDefinition("""
            SELECT p.id AS publication_id, p.title, p.description, p.tags_json, ci.tags_json AS item_tags_json, ci.duration_ms,
              COALESCE(p.published_at, p.updated_at) AS published_at
            FROM pub_publications p
            JOIN pub_content_items ci ON ci.id = p.content_item_id
            WHERE p.destination_id = @destinationId AND p.status = 'Published' AND p.remote_id IS NOT NULL
              AND COALESCE(p.published_at, p.updated_at) <= @before
            ORDER BY COALESCE(p.published_at, p.updated_at), p.id
            """, new { destinationId, before = ToMs(publishedBeforeUtc) }, cancellationToken: ct));
        return [.. rows.Select(r =>
        {
            var tags = StringList(r.TagsJson);
            return new LearningPost(r.PublicationId, r.Title, r.Description, tags.Count > 0 ? tags : StringList(r.ItemTagsJson),
                r.DurationMs is > 0 ? r.DurationMs.Value / 1000.0 : null, FromMs(r.PublishedAt));
        })];
    }

    public async Task<IReadOnlyList<ChannelLesson>> ListAsync(IReadOnlyCollection<string>? destinationIds, string? status, CancellationToken ct)
    {
        await using var db = await factory.OpenAsync().ConfigureAwait(false);
        const string sql = """
            SELECT id, destination_id, text, evidence, status, sample_count, created_at, updated_at FROM pub_channel_lessons
            WHERE (@status IS NULL OR status = @status) {0}
            ORDER BY destination_id, created_at, rowid
            """;
        var rows = new List<LessonRow>();
        if (destinationIds is null)
            rows.AddRange(await db.QueryAsync<LessonRow>(new CommandDefinition(string.Format(sql, ""), new { status }, cancellationToken: ct)));
        else
            foreach (var chunk in destinationIds.Distinct().Chunk(IdChunk))
                rows.AddRange(await db.QueryAsync<LessonRow>(new CommandDefinition(string.Format(sql, "AND destination_id IN @ids"),
                    new { status, ids = chunk }, cancellationToken: ct)));
        return [.. rows.Select(r => new ChannelLesson(r.Id, r.DestinationId, r.Text, r.Evidence, r.Status, r.SampleCount, FromMs(r.CreatedAt),
            FromMs(r.UpdatedAt)))];
    }

    public async Task ReplaceProposedAsync(string destinationId, IReadOnlyList<ChannelLesson> lessons, CancellationToken ct)
    {
        await using var db = await factory.OpenAsync().ConfigureAwait(false);
        await using var tx = await db.BeginTransactionAsync(ct);
        await db.ExecuteAsync(new CommandDefinition("DELETE FROM pub_channel_lessons WHERE destination_id = @destinationId AND status = @status",
            new { destinationId, status = ChannelLessonStatuses.Proposed }, tx, cancellationToken: ct));
        foreach (var l in lessons)
            await db.ExecuteAsync(new CommandDefinition("""
                INSERT INTO pub_channel_lessons(id, destination_id, text, evidence, status, sample_count, created_at, updated_at)
                VALUES (@id, @destinationId, @text, @evidence, @status, @sampleCount, @createdAt, @updatedAt)
                """,
                new
                {
                    id = l.Id, destinationId, text = l.Text, evidence = l.Evidence, status = ChannelLessonStatuses.Proposed, sampleCount = l.SampleCount,
                    createdAt = ToMs(l.CreatedUtc), updatedAt = ToMs(l.UpdatedUtc)
                }, tx, cancellationToken: ct));
        await tx.CommitAsync(ct);
    }

    public async Task<bool> SetStatusAsync(string id, string status, DateTimeOffset now, CancellationToken ct)
    {
        await using var db = await factory.OpenAsync().ConfigureAwait(false);
        return await db.ExecuteAsync(new CommandDefinition("UPDATE pub_channel_lessons SET status = @status, updated_at = @now WHERE id = @id",
            new { id, status, now = ToMs(now) }, cancellationToken: ct)) > 0;
    }
}
