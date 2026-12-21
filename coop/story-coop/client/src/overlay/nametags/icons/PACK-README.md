# ReVIved / Online play

40 original multiplayer symbols. Vector coordinates share a 32 × 32 canvas. All PNGs have transparent backgrounds. No game assets or fonts are required.

## Using the files

- **color** contains the illustrated category colors. **tint** contains neutral white artwork with a near-black outline and interior details. Multiply its RGB by a player or crew color while retaining alpha; choose light, saturated tints for contrast.
- Each style has editable SVGs and individual PNGs at 16, 24, 32, 48, 64, and 128 px. Start with 24–32 px for map/menu icons and 32–48 px for overhead markers. The more detailed vehicle icons read best at 24 px or larger.
- **manifest.json** lists stable IDs, display labels, atlas rectangles and normalized anchors. Both 512 × 512 atlases have the same layout, with 64 × 64 cells. Rectangle and anchor origins are the top left. Crop the entire indicated cell, including transparency. For mipmapped atlases, generate padded mip levels during import or use the individual PNGs.
- **Icon-guide.png** shows all 40 symbols and two illustrated examples. Labels in the examples are separate UI text.

## Player markers

Place a roster-linked **player-peer** blip at the map coordinate. Use **player-above** and **player-below** for a significant elevation difference, with a small deadband to avoid flicker. **player-self** points up before rotation. **marker-edge** points right before rotation.

Use **marker-visible** above a visible teammate. Switch to **marker-occluded** when your renderer reports that the teammate is behind geometry. Position either overhead icon with the anchor in the manifest and the same team tint so the marker stays put during the transition. The broken corner frame distinguishes the through-wall state without relying on color. Use **marker-edge** once the teammate is off-screen. Visibility tests, projection, blip updates, and name/distance labels belong to the game overlay; this pack supplies artwork.

**marker-ping** uses its tip as anchor. Rally and finish flags anchor at the pole base. Other map icons are centered unless the manifest specifies otherwise.
