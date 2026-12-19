-- The guarded chat write is the sole authority for an association change.
-- No second UPDATE of chats: a stale generation or a no-op has no side effects.
CREATE TRIGGER chat_sources_moved AFTER UPDATE OF project_id ON chats
WHEN old.project_id IS NOT new.project_id BEGIN
    UPDATE topics SET project_id=new.project_id
        WHERE source_kind='chat' AND source_id=new.id;
    UPDATE parked SET source_kind=NULL, source_id=NULL, source_item=NULL
        WHERE source_kind='chat' AND source_id=new.id AND project_id IS NOT new.project_id;
    UPDATE knowledge SET source_kind=NULL, source_id=NULL
        WHERE source_kind='chat' AND source_id=new.id AND project_id IS NOT new.project_id;
    UPDATE artifacts SET chat_id=NULL, source_id=NULL
        WHERE chat_id=new.id AND project_id IS NOT new.project_id;
END;

-- Retain index history (the index renders missing chats as "Deleted chat").
-- Never transfer saved content, artifact paths or versions between projects.
CREATE TRIGGER chat_sources_deleted AFTER DELETE ON chats BEGIN
    UPDATE parked SET source_kind=NULL, source_id=NULL, source_item=NULL
        WHERE source_kind='chat' AND source_id=old.id;
    UPDATE knowledge SET source_kind=NULL, source_id=NULL
        WHERE source_kind='chat' AND source_id=old.id;
    UPDATE artifacts SET chat_id=NULL, source_id=NULL WHERE chat_id=old.id;
END;

-- A background index scan can finish after a move.
CREATE TRIGGER chat_topic_inserted AFTER INSERT ON topics
WHEN new.source_kind='chat' AND EXISTS (
    SELECT 1 FROM chats WHERE id=new.source_id AND project_id IS NOT new.project_id
) BEGIN
    UPDATE topics SET project_id=(SELECT project_id FROM chats WHERE id=new.source_id) WHERE id=new.id;
END;

CREATE TRIGGER parked_chat_source BEFORE INSERT ON parked
WHEN new.source_kind='chat' AND EXISTS (
    SELECT 1 FROM chats WHERE id=new.source_id AND project_id IS NOT NULL AND project_id<>new.project_id
) BEGIN SELECT RAISE(ABORT, 'Source chat changed projects'); END;

CREATE TRIGGER knowledge_chat_source BEFORE INSERT ON knowledge
WHEN new.source_kind='chat' AND EXISTS (
    SELECT 1 FROM chats WHERE id=new.source_id AND project_id IS NOT NULL AND project_id<>new.project_id
) BEGIN SELECT RAISE(ABORT, 'Source chat changed projects'); END;

CREATE TRIGGER knowledge_chat_source_updated BEFORE UPDATE OF source_kind, source_id, project_id ON knowledge
WHEN new.source_kind='chat' AND EXISTS (
    SELECT 1 FROM chats WHERE id=new.source_id AND project_id IS NOT NULL AND project_id<>new.project_id
) BEGIN SELECT RAISE(ABORT, 'Source chat changed projects'); END;

-- Repair existing cross-project links once. A global chat can be cited by
-- a project, so its lack of an owner alone is not evidence of a prior move.
UPDATE topics SET project_id=(SELECT project_id FROM chats WHERE id=topics.source_id)
WHERE source_kind='chat' AND EXISTS (
    SELECT 1 FROM chats WHERE id=topics.source_id AND project_id IS NOT topics.project_id
);
UPDATE parked SET source_kind=NULL, source_id=NULL, source_item=NULL
WHERE source_kind='chat' AND EXISTS (
    SELECT 1 FROM chats WHERE id=parked.source_id AND project_id IS NOT NULL AND project_id<>parked.project_id
);
UPDATE knowledge SET source_kind=NULL, source_id=NULL
WHERE source_kind='chat' AND EXISTS (
    SELECT 1 FROM chats WHERE id=knowledge.source_id AND project_id IS NOT NULL AND project_id<>knowledge.project_id
);
UPDATE artifacts SET chat_id=NULL, source_id=NULL
WHERE project_id IS NOT NULL AND EXISTS (
    SELECT 1 FROM chats WHERE id=artifacts.chat_id AND project_id IS NOT NULL AND project_id<>artifacts.project_id
);
