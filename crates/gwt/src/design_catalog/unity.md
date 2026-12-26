### UNITY-1: Rules live outside MonoBehaviour

Game rules are plain C# classes. A `MonoBehaviour` passes input and time to them and shows the result.

- Forbidden: a game rule that only runs inside `Update`, and one that reads `Time.deltaTime` or `Random` itself.

### UNITY-2: References are given, not searched

An object receives what it needs from the scene, a `ScriptableObject` or an installer.

- Forbidden: `Find`, `FindObjectOfType` and new singletons in game code.
