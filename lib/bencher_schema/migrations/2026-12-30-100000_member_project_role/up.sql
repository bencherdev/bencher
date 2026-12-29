-- A project role alone grants its project, so only a member of the project's organization holds one.
DELETE FROM project_role
WHERE NOT EXISTS (
        SELECT 1
        FROM project
            INNER JOIN organization_role ON organization_role.organization_id = project.organization_id
        WHERE project.id = project_role.project_id
            AND organization_role.user_id = project_role.user_id
    );
