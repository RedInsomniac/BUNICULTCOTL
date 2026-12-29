/*
 * PROJECT:     Cult of the Lamb Multiplayer Mod (MultiCult M2 Shadow Dev Fork)
 * LICENSE:     MIT (https://spdx.org/licenses/MIT)
 * PURPOSE:     Versioning class file
 * COPYRIGHT:	Copyright 2025 GeoB99 <geobman1999@gmail.com>
 *              Copyright 2026 MultiCult contributors
 */

/* IMPORTS ********************************************************************/

using COTLMP;

/* CLASSES & CODE *************************************************************/

namespace COTLMP.Data
{
    /// <summary>
    /// Separate development plugin identity for MultiCult so it cannot co-load
    /// alongside upstream COTLMP ("geob99.cotl.cotlmp").
    /// </summary>
    public class Version
    {
        public const string UpstreamCotlMpGuid = "geob99.cotl.cotlmp";
        public const string CotlMpGuid = "codebuni.cotl.multicult.dev";
        public const string CotlMpName = "MultiCult (M2 Shadow Dev)";
        public const string CotlMpVer = "0.9.5.5";
        public const string BuildIdentity = "0.9.5-exp.5";
    }
}

/* EOF */
