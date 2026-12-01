UPDATE user_settings
SET ai_preferences = json_remove(
    json_set(
        ai_preferences,
        '$.instructions',
        trim(
            coalesce(json_extract(ai_preferences, '$.aboutYou'), '')
            || CASE
                WHEN trim(coalesce(json_extract(ai_preferences, '$.aboutYou'), '')) <> ''
                    AND trim(coalesce(json_extract(ai_preferences, '$.responseInstructions'), '')) <> ''
                THEN char(10) || char(10)
                ELSE ''
            END
            || coalesce(json_extract(ai_preferences, '$.responseInstructions'), '')
        )
    ),
    '$.aboutYou',
    '$.responseInstructions'
)
WHERE json_valid(ai_preferences)
    AND (json_type(ai_preferences, '$.aboutYou') IS NOT NULL
        OR json_type(ai_preferences, '$.responseInstructions') IS NOT NULL);
