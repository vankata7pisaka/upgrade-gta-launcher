# client/src/game (Agent A; the `GameApi` trait signature in mod.rs is owned by Agent B)
The real `GameApi`: addresses, readers, puppets, vehicles. Contract in docs/work-split.md.
Changes to the trait go through a board request `B<n> GameApi: ...`.
