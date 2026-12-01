UPDATE user_settings
SET code_preferences = json_remove(code_preferences, '$.comments')
WHERE json_valid(code_preferences)
    AND json_type(code_preferences, '$.comments') IS NOT NULL;
